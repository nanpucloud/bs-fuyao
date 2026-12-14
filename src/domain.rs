//! 数据源域映射：`{action, domain, as_of, symbols, config}` → 能力 → fuyao 端点 → 规范行。
//!
//! 能力表在 `capabilities.rs`；本模块只负责把请求解析到能力、构造参数、抽取行。

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

use crate::capabilities::{
    self, Capability, CapabilityDomain, Status, A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS,
    A_SHARE_PRICES_HISTORICAL,
};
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
    #[error("能力 {0:?} 未在注册表登记；见 docs/能力映射-v1.md")]
    CapabilityUnknown(String),
    #[error("能力 {0} 已登记但尚未接入（阶段 1+），当前不发起请求")]
    CapabilityPending(&'static str),
    #[error("能力 {0} 仅同花顺 AI 客户端可用，官方未开放外部接入")]
    CapabilityNotPublic(&'static str),
    #[error("能力 {0} 不属于域 {1:?}（该能力归属 {2}）")]
    CapabilityDomainMismatch(&'static str, String, &'static str),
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
            Self::CapabilityUnknown(_) => "fuyao.capability_unknown",
            Self::CapabilityPending(_) => "fuyao.capability_pending",
            Self::CapabilityNotPublic(_) => "fuyao.capability_not_public",
            Self::CapabilityDomainMismatch(..) => "fuyao.capability_domain_mismatch",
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
    pub capability: Option<String>,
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

/// 已接入的可执行能力；注册表里的其余条目在执行前被拒。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Executable {
    DailyHistorical,
    CorporateAction,
}

impl Executable {
    fn resolve(cap: &Capability) -> Result<Self, EngineError> {
        if cap.status == Status::NotPublic {
            return Err(EngineError::CapabilityNotPublic(cap.id));
        }
        match cap.id {
            A_SHARE_PRICES_HISTORICAL => Ok(Self::DailyHistorical),
            A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS => Ok(Self::CorporateAction),
            other => Err(EngineError::CapabilityPending(other)),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::DailyHistorical => "daily",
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
    let capability = resolve_capability(&req)?;
    let executable = Executable::resolve(capability)?;
    if req.symbols.len() != 1 {
        return Err(EngineError::SymbolCount(executable.label(), req.symbols.len()));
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
    let params = params_for(executable, &symbol, as_of_ms, &req.config);
    let result = client
        .get(base, &api_key, capability.endpoint, &params)
        .await;
    if !result.ok {
        return Err(EngineError::Upstream {
            code: result.code,
            http: result.http_status,
            message: result.message.unwrap_or_default(),
        });
    }
    let mut rows = rows_for(executable, &symbol, &result.data, as_of_ms);
    rows.sort_by(|a, b| a.event_time.cmp(&b.event_time));
    Ok(rows)
}

/// 请求里的 `capability` 优先；缺省时取所属域的默认能力。
fn resolve_capability(req: &Request) -> Result<&'static Capability, EngineError> {
    let domain = parse_domain(&req.domain)?;
    let capability = match req.capability.as_deref() {
        Some(id) => capabilities::find(id).ok_or_else(|| EngineError::CapabilityUnknown(id.to_string()))?,
        None => capabilities::domain_default(domain)
            .ok_or_else(|| EngineError::DomainUnsupported(req.domain.clone()))?,
    };
    if capability.status == Status::NotPublic {
        return Err(EngineError::CapabilityNotPublic(capability.id));
    }
    if capability.domain != domain {
        return Err(EngineError::CapabilityDomainMismatch(
            capability.id,
            req.domain.clone(),
            capability.domain.label(),
        ));
    }
    Ok(capability)
}

fn parse_domain(raw: &str) -> Result<CapabilityDomain, EngineError> {
    match raw {
        "daily" => Ok(CapabilityDomain::Daily),
        "corporate_action" => Ok(CapabilityDomain::CorporateAction),
        other => Err(EngineError::DomainUnsupported(other.to_string())),
    }
}

fn params_for(executable: Executable, symbol: &str, as_of_ms: i64, cfg: &Config) -> Value {
    let (start_ms, end_ms, start_date, end_date) =
        window(as_of_ms, cfg.lookback_days.unwrap_or(DEFAULT_LOOKBACK_DAYS));
    match executable {
        Executable::DailyHistorical => json!({
            "thscode": symbol,
            "interval": "1d",
            "start": start_ms,
            "end": end_ms,
            "adjust": cfg.adjust.as_deref().unwrap_or("none"),
        }),
        Executable::CorporateAction => json!({
            "thscode": symbol,
            "from": start_date,
            "to": end_date,
        }),
    }
}

fn rows_for(executable: Executable, symbol: &str, data: &Value, as_of_ms: i64) -> Vec<Row> {
    let (time_key, value_key) = match executable {
        Executable::DailyHistorical => ("date_ms", "close_price"),
        Executable::CorporateAction => ("ex_date_ms", "dividend_per_share"),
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

/// `[as_of - lookback_days, as_of]` 窗口：日线用毫秒时间戳，除复权用日期字符串。
fn window(as_of_ms: i64, lookback_days: i64) -> (i64, i64, String, String) {
    let as_of = DateTime::<Utc>::from_timestamp_millis(as_of_ms)
        .expect("as_of 由本模块解析，必然合法")
        .with_timezone(&shanghai());
    let start = as_of - chrono::Duration::days(lookback_days.max(0));
    (
        start.timestamp_millis(),
        as_of.timestamp_millis(),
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
        let (start_ms, end_ms, start_date, end_date) = window(as_of, 5);
        assert_eq!((start_date.as_str(), end_date.as_str()), ("2026-12-06", "2026-12-11"));
        assert_eq!(end_ms, as_of);
        assert_eq!(start_ms, as_of - 5 * 86_400_000);
    }

    #[test]
    fn pit_filters_future_rows() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        let data = json!({"item": [
            {"date_ms": as_of - 86_400_000, "close_price": 10.5},
            {"date_ms": as_of + 86_400_000, "close_price": 99.0},
        ]});
        let rows = rows_for(Executable::DailyHistorical, "600519.SH", &data, as_of);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, 10.5);
    }

    #[test]
    fn corporate_action_reads_dividend() {
        let as_of = parse_as_of("2026-12-11").unwrap();
        let data = json!({"item": [{"ex_date_ms": as_of - 1, "dividend_per_share": 0.3}]});
        let rows = rows_for(Executable::CorporateAction, "600519.SH", &data, as_of);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, 0.3);
    }

    fn req(domain: &str, capability: Option<&str>) -> Request {
        Request {
            action: "read".to_string(),
            domain: domain.to_string(),
            capability: capability.map(str::to_string),
            as_of: "2026-12-11".to_string(),
            symbols: vec!["600519.SH".to_string()],
            config: Config::default(),
        }
    }

    #[test]
    fn domain_default_resolves_to_implemented_capability() {
        let cap = resolve_capability(&req("daily", None)).unwrap();
        assert_eq!(cap.id, A_SHARE_PRICES_HISTORICAL);
        assert!(matches!(
            Executable::resolve(cap),
            Ok(Executable::DailyHistorical)
        ));
        let cap = resolve_capability(&req("corporate_action", None)).unwrap();
        assert_eq!(cap.id, A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS);
    }

    #[test]
    fn explicit_pending_capability_is_rejected_without_http() {
        let cap = resolve_capability(&req("daily", Some("a-share/prices/snapshot"))).unwrap();
        assert_eq!(
            Executable::resolve(cap).unwrap_err().code(),
            "fuyao.capability_pending"
        );
    }

    #[test]
    fn client_only_capability_is_rejected() {
        let err = resolve_capability(&req("daily", Some("@a-share/capital-flow/snapshot"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_not_public");
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let err = resolve_capability(&req("daily", Some("a-share/nope"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_unknown");
    }

    #[test]
    fn capability_domain_mismatch_is_rejected() {
        let err = resolve_capability(&req("daily", Some("a-share/financials/indicators"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_domain_mismatch");
    }

    #[test]
    fn pending_domain_without_capability_stays_unsupported() {
        let err = resolve_capability(&req("tick", None)).unwrap_err();
        assert_eq!(err.code(), "fuyao.domain_unsupported");
    }
}
