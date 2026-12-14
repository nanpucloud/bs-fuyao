//! 扶摇 HTTP 引擎：GET + `X-api-key` + 两步信封 + 15 QPS 串行闸 + 可重试错误码退避。
//!
//! 移植自 protocol-fuyao（Apache-2.0，见 NOTICE）。与参考实现的差异：
//! - 限速闸改为每客户端一个（参考实现是进程级 static，多客户端/测试会互相拖慢）；
//! - 退避与最小间隔可配，默认值与原实现一致（500ms 递增、1/15s）。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

pub const DEFAULT_BASE: &str = "https://fuyao.aicubes.cn";
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 1000 / 15;
pub const DEFAULT_BACKOFF_MS: u64 = 500;
const RETRYABLE_CODES: &[i64] = &[4001, 5001, 5002, 5003];
const MAX_ATTEMPTS: usize = 3;

/// 一次调用完整信封的结果；`ok=false` 时 `code`/`message`/`http_status` 尽量带回。
#[derive(Debug, Serialize)]
pub struct CallResult {
    pub ok: bool,
    pub data: Value,
    pub code: Option<i64>,
    pub message: Option<String>,
    pub http_status: Option<u16>,
}

pub struct FuyaoClient {
    http: reqwest::Client,
    min_interval: Duration,
    backoff: Duration,
    last: Mutex<Option<Instant>>,
}

impl FuyaoClient {
    pub fn new(min_interval_ms: u64, backoff_ms: u64) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .build()
            .expect("fuyao HTTP 客户端构建失败（结构性依赖）");
        Self {
            http,
            min_interval: Duration::from_millis(min_interval_ms),
            backoff: Duration::from_millis(backoff_ms),
            last: Mutex::new(None),
        }
    }

    /// 通用 GET：`base + path`，params 原样进 query（None 由调用方剔除，数组展开为重复键）。
    pub async fn get(&self, base: &str, api_key: &str, path: &str, params: &Value) -> CallResult {
        let base = if base.trim().is_empty() {
            DEFAULT_BASE
        } else {
            base.trim().trim_end_matches('/')
        };
        let url = format!("{base}{}", normalize_path(path));
        let pairs = json_params_to_pairs(params);

        let mut last_err: Option<(Option<u16>, String)> = None;
        for attempt in 0..MAX_ATTEMPTS {
            self.rate_limit().await;
            let mut req = self
                .http
                .get(&url)
                .header("X-api-key", api_key)
                .header("Accept", "application/json");
            if !pairs.is_empty() {
                req = req.query(&pairs);
            }
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status == 429 {
                        last_err = Some((Some(429), "HTTP 429 rate limited".to_string()));
                        if self.retryable_attempt(attempt) {
                            self.sleep_backoff(attempt).await;
                            continue;
                        }
                        return failure(Some(4001), "HTTP 429 rate limited".to_string(), Some(429));
                    }
                    let text = resp.text().await.unwrap_or_default();
                    let envelope: Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(e) => {
                            last_err = Some((Some(status), format!("响应不是 JSON: {e}")));
                            if self.retryable_attempt(attempt) {
                                self.sleep_backoff(attempt).await;
                                continue;
                            }
                            return failure(None, format!("响应不是 JSON: {e}"), Some(status));
                        }
                    };
                    let code = envelope.get("code").and_then(Value::as_i64).unwrap_or(0);
                    if code == 0 {
                        return CallResult {
                            ok: true,
                            data: envelope.get("data").cloned().unwrap_or(Value::Null),
                            code: Some(0),
                            message: None,
                            http_status: Some(status),
                        };
                    }
                    if code == 3002 {
                        return CallResult {
                            ok: true,
                            data: Value::Null,
                            code: Some(3002),
                            message: Some("数据未就绪，按空结果返回".to_string()),
                            http_status: Some(status),
                        };
                    }
                    if RETRYABLE_CODES.contains(&code) && self.retryable_attempt(attempt) {
                        self.sleep_backoff(attempt).await;
                        continue;
                    }
                    return failure(
                        Some(code),
                        envelope
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("上游返回非零 code")
                            .to_string(),
                        Some(status),
                    );
                }
                Err(e) => {
                    last_err = Some((None, format!("{}: {e}", type_name(&e))));
                    if self.retryable_attempt(attempt) {
                        self.sleep_backoff(attempt).await;
                        continue;
                    }
                }
            }
        }
        let (status, msg) = last_err.unwrap_or((None, "请求失败".to_string()));
        failure(None, msg, status)
    }

    fn retryable_attempt(&self, attempt: usize) -> bool {
        attempt + 1 < MAX_ATTEMPTS
    }

    async fn sleep_backoff(&self, attempt: usize) {
        let factor = (attempt as u32) + 1;
        tokio::time::sleep(self.backoff * factor).await;
    }

    /// 串行闸：距上次调用不足最小间隔则 sleep 补足（默认 1/15 秒）。
    async fn rate_limit(&self) {
        let wait = {
            let mut guard = self.last.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            let wait = match *guard {
                Some(last) => {
                    let elapsed = now.duration_since(last);
                    if elapsed < self.min_interval {
                        Some(self.min_interval - elapsed)
                    } else {
                        None
                    }
                }
                None => None,
            };
            *guard = Some(now);
            wait
        };
        if let Some(d) = wait {
            tokio::time::sleep(d).await;
        }
    }
}

fn failure(code: Option<i64>, message: String, http_status: Option<u16>) -> CallResult {
    CallResult {
        ok: false,
        data: Value::Null,
        code,
        message: Some(message),
        http_status,
    }
}

fn normalize_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    }
}

fn type_name(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "TimeoutException"
    } else if e.is_connect() {
        "ConnectError"
    } else {
        "HTTPError"
    }
}

/// JSON 对象 → query 键值对；数组展开为重复键，None/Null 跳过。
fn json_params_to_pairs(params: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Value::Object(map) = params {
        for (k, v) in map {
            push_param(&mut out, k, v);
        }
    }
    out
}

fn push_param(out: &mut Vec<(String, String)>, key: &str, value: &Value) {
    match value {
        Value::Null => {}
        Value::String(s) => out.push((key.to_string(), s.clone())),
        Value::Bool(b) => out.push((key.to_string(), b.to_string())),
        Value::Number(n) => out.push((key.to_string(), n.to_string())),
        Value::Array(items) => {
            for it in items {
                push_param(out, key, it);
            }
        }
        Value::Object(_) => out.push((key.to_string(), value.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn params_expand_arrays_and_skip_null() {
        let p = json!({"codes": ["600519", "000001"], "limit": 5, "x": null, "b": true});
        let pairs = json_params_to_pairs(&p);
        assert!(pairs.contains(&("codes".to_string(), "600519".to_string())));
        assert!(pairs.contains(&("codes".to_string(), "000001".to_string())));
        assert!(pairs.contains(&("limit".to_string(), "5".to_string())));
        assert!(pairs.contains(&("b".to_string(), "true".to_string())));
        assert!(!pairs.iter().any(|(k, _)| k == "x"));
    }

    #[test]
    fn path_normalization() {
        assert_eq!(normalize_path("api/x"), "/api/x");
        assert_eq!(normalize_path("/api/x"), "/api/x");
    }
}
