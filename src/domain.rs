//! 数据源域映射：`{action, domain, as_of, symbols, config}` → fuyao 端点 → 规范行。

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

use crate::client::{FuyaoClient, DEFAULT_BACKOFF_MS, DEFAULT_BASE, DEFAULT_MIN_INTERVAL_MS};

pub const DEFAULT_API_KEY_ENV: &str = "BOSHU_FUYAO_API_KEY";
pub const DEFAULT_LOOKBACK_DAYS: i64 = 5;

/// 引擎稳定错误码；内核 compiled 泳道按码分派，不解析消息。
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("请求体不是合法 JSON：{0}")]
    InvalidPayload(String),
    #[error("action 只支持 read，收到 {0:?}")]
    InvalidAction(String),
    #[error("缺少 as_of 或格式不是 YYYY-MM-DD[THH:MM:SS]")]
    InvalidAsOf,
    #[error("域 {0:?} 暂不支持；v1 支持 daily / corporate_action")]
    DomainUnsupported(String),
    #[error("域 {0} 需要恰好 1 个标的（fuyao 单码约束），收到 {1} 个")]
    SymbolCount(&'static str, usize),
    #[error("未配置 API Key：环境变量 {0} 为空或未设置")]
    MissingApiKey(String),
    #[error("上游调用失败：code={code:?} http={http:?} {message}")]
    Upstream {
        code: Option<i64>,
        http: Option<u16>,
        message: String,
    },
}

impl EngineError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPayload(_) => "fuyao.invalid_payload",
            Self::InvalidAction(_) => "fuyao.invalid_action",
            Self::InvalidAsOf => "fuyao.invalid_as_of",
            Self::DomainUnsupported(_) => "fuyao.domain_unsupported",
            Self::SymbolCount(..) => "fuyao.symbol_count",
            Self::MissingApiKey(_) => "fuyao.missing_api_key",
            Self::Upstream { .. } => "fuyao.upstream",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub as_of: String,
    #[serde(default)]
    pub symbols: Vec<String>,
    #[serde(default)]
    pub config: Config,
}

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub lookback_days: Option<i64>,
    pub adjust: Option<String>,
    pub min_interval_ms: Option<u64>,
    pub backoff_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    Daily,
    CorporateAction,
}

impl Domain {
    fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw {
            "daily" => Ok(Self::Daily),
            "corporate_action" => Ok(Self::CorporateAction),
            other => Err(EngineError::DomainUnsupported(other.to_string())),
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Daily => "/api/a-share/prices/historical",
            Self::CorporateAction => "/api/a-share/corporate-actions/adjustment-factors",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::CorporateAction => "corporate_action",
        }
    }
}

#[derive(Debug, serde::Serialize, PartialEq)]
pub struct Row {
    pub symbol: String,
    pub value: f64,
    pub event_time: String,
}

/// 解析并执行一次 `read`；成功返回行，失败返回稳定码错误。
pub async fn run(input: &str) -> Result<Vec<Row>, EngineError> {
    let req: Request =
        serde_json::from_str(input).map_err(|e| EngineError::InvalidPayload(e.to_string()))?;
    if req.action != "read" {
        return Err(EngineError::InvalidAction(req.action));
    }
    let domain = Domain::parse(&req.domain)?;
    if req.symbols.len() != 1 {
        return Err(EngineError::SymbolCount(domain.label(), req.symbols.len()));
    }
    let as_of_ms = parse_as_of(&req.as_of)?;
    let api_key = api_key(&req.config)?;
    let client = FuyaoClient::new(
        req.config
            .min_interval_ms
            .unwrap_or(DEFAULT_MIN_INTERVAL_MS),
        req.config.backoff_ms.unwrap_or(DEFAULT_BACKOFF_MS),
    );
    let base = req.config.base_url.as_deref().unwrap_or(DEFAULT_BASE);
    let symbol = req.symbols[0].trim().to_string();
    let params = params_for(domain, &symbol, as_of_ms, &req.config);
    let result = client.get(base, &api_key, domain.endpoint(), &params).await;
    if !result.ok {
        return Err(EngineError::Upstream {
            code: result.code,
            http: result.http_status,
            message: result.message.unwrap_or_default(),
        });
    }
    let mut rows = rows_for(domain, &symbol, &result.data, as_of_ms);
    rows.sort_by(|a, b| a.event_time.cmp(&b.event_time));
    Ok(rows)
}

fn params_for(domain: Domain, symbol: &str, as_of_ms: i64, cfg: &Config) -> Value {
    let (start, end) = window(as_of_ms, cfg.lookback_days.unwrap_or(DEFAULT_LOOKBACK_DAYS));
    match domain {
        Domain::Daily => json!({
            "thscode": symbol,
            "interval": "1d",
            "start": start,
            "end": end,
            "adjust": cfg.adjust.as_deref().unwrap_or("none"),
        }),
        Domain::CorporateAction => json!({
            "thscode": symbol,
            "from": start,
            "to": end,
        }),
    }
}

fn rows_for(domain: Domain, symbol: &str, data: &Value, as_of_ms: i64) -> Vec<Row> {
    let (time_key, value_key) = match domain {
        Domain::Daily => ("date_ms", "close_price"),
        Domain::CorporateAction => ("ex_date_ms", "dividend_per_share"),
    };
    records(data)
        .into_iter()
        .filter_map(|item| {
            let ms = item.get(time_key).and_then(Value::as_i64)?;
            if ms > as_of_ms {
                return None;
            }
            let value = item.get(value_key).and_then(Value::as_f64)?;
            Some(Row {
                symbol: symbol.to_string(),
                value,
                event_time: format_ms(ms),
            })
        })
        .collect()
}

/// 兼容 `data.item` / `items` / `list` / `rows` / 顶层数组五种信封。
fn records(data: &Value) -> Vec<&Value> {
    if let Value::Array(items) = data {
        return items.iter().collect();
    }
    for key in ["item", "items", "list", "rows"] {
        if let Some(Value::Array(items)) = data.get(key) {
            return items.iter().collect();
        }
    }
    Vec::new()
}

fn api_key(cfg: &Config) -> Result<String, EngineError> {
    let name = cfg
        .api_key_env
        .as_deref()
        .unwrap_or(DEFAULT_API_KEY_ENV)
        .to_string();
    match std::env::var(&name) {
        Ok(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(EngineError::MissingApiKey(name)),
    }
}

fn shanghai() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("+08:00 是合法偏移")
}

fn parse_as_of(raw: &str) -> Result<i64, EngineError> {
    let naive = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| {
            NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
                .map(|date| date.and_hms_opt(0, 0, 0).expect("00:00:00 合法"))
        })
        .map_err(|_| EngineError::InvalidAsOf)?;
    Ok(shanghai()
        .from_local_datetime(&naive)
        .single()
        .expect("+08:00 无夏令时")
        .timestamp_millis())
}

fn format_ms(ms: i64) -> String {
    match DateTime::<Utc>::from_timestamp_millis(ms) {
        Some(dt) => dt
            .with_timezone(&shanghai())
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string(),
        None => String::new(),
    }
}

/// `[as_of - lookback_days, as_of]` 的日期窗口，按 Asia/Shanghai 取日。
fn window(as_of_ms: i64, lookback_days: i64) -> (String, String) {
    let as_of = DateTime::<Utc>::from_timestamp_millis(as_of_ms)
        .expect("as_of 由本模块解析，必然合法")
        .with_timezone(&shanghai());
    let start = as_of - chrono::Duration::days(lookback_days.max(0));
    (
        start.format("%Y-%m-%d").to_string(),
        as_of.format("%Y-%m-%d").to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_of_accepts_date_and_datetime() {
        let a = parse_as_of("2026-12-11").unwrap();
        let b = parse_as_of("2026-12-11T00:00:00").unwrap();
        assert_eq!(a, b);
        assert!(parse_as_of("2026/12/11").is_err());
    }

    #[test]
    fn window_uses_lookback_days() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        assert_eq!(window(as_of, 5), ("2026-12-06".into(), "2026-12-11".into()));
    }

    #[test]
    fn pit_filters_future_rows() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        let data = json!({"item": [
            {"date_ms": as_of - 86_400_000, "close_price": 10.5},
            {"date_ms": as_of + 86_400_000, "close_price": 99.0},
        ]});
        let rows = rows_for(Domain::Daily, "600519.SH", &data, as_of);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, 10.5);
    }

    #[test]
    fn corporate_action_reads_dividend() {
        let as_of = parse_as_of("2026-12-11").unwrap();
        let data = json!({"item": [{"ex_date_ms": as_of - 1, "dividend_per_share": 0.3}]});
        let rows = rows_for(Domain::CorporateAction, "600519.SH", &data, as_of);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, 0.3);
    }
}
