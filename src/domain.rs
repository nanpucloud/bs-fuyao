//! 数据源引擎：`{action, domain, capability, as_of, symbols, config}` → 能力 → fuyao 端点 → 规范行。
//!
//! 能力表在 `capabilities.rs`；本模块负责把请求解析到能力、构造参数、抽取行。

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use thiserror::Error;

use crate::capabilities::{self, Capability, CapabilityDomain, Status};
use crate::client::{FuyaoClient, DEFAULT_BACKOFF_MS, DEFAULT_BASE, DEFAULT_MIN_INTERVAL_MS};

pub const DEFAULT_API_KEY_ENV: &str = "BOSHU_FUYAO_API_KEY";
pub const DEFAULT_LOOKBACK_DAYS: i64 = 5;
/// 铂书统一约定（D-70）：K 线默认前复权。
pub const DEFAULT_ADJUST: &str = "forward";

/// 引擎稳定错误码；内核 compiled 泳道按码分派，不解析消息。
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("请求体不是合法 JSON：{0}")]
    InvalidPayload(String),
    #[error("action 只支持 read，收到 {0:?}")]
    InvalidAction(String),
    #[error("缺少 as_of 或格式不是 YYYY-MM-DD[THH:MM:SS]")]
    InvalidAsOf,
    #[error("域 {0:?} 暂不支持；可用域见 docs/能力映射-v1.md")]
    DomainUnsupported(String),
    #[error("能力 {0:?} 未在注册表登记；见 docs/能力映射-v1.md")]
    CapabilityUnknown(String),
    #[error("能力 {0} 尚未接入（meta/dump 走独立 action），当前不发起请求")]
    CapabilityPending(&'static str),
    #[error("能力 {0} 仅同花顺 AI 客户端可用，官方未开放外部接入")]
    CapabilityNotPublic(&'static str),
    #[error("能力 {0} 不属于域 {1:?}（该能力归属 {2}）")]
    CapabilityDomainMismatch(&'static str, String, &'static str),
    #[error("能力 {0} 的行映射缺失（注册表不完整）")]
    CapabilityMapping(String),
    #[error("{0} 需要 {1} 个标的，收到 {2} 个")]
    SymbolCount(&'static str, String, usize),
    #[error("未配置 API Key：环境变量 {0} 为空或未设置")]
    MissingApiKey(String),
    #[error("缺少必填参数 {0}；请在请求 params 或 config.params 中传入")]
    MissingParam(String),
    #[error("上游调用失败：code={code:?} http={http:?} {message}")]
    Upstream {
        code: Option<i64>,
        http: Option<u16>,
        message: String,
    },
    #[error("分片请求失败：{0}")]
    ChunkFailed(String),
    #[error("分片返回了未请求的标的（能力 {0}）")]
    ChunkMismatch(String),
    #[error("dump 文件过大：{0}")]
    DumpTooLarge(String),
    #[error("dump 下载或解析失败：{0}")]
    DumpFailed(String),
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
            Self::CapabilityMapping(_) => "fuyao.capability_mapping",
            Self::SymbolCount(..) => "fuyao.symbol_count",
            Self::MissingApiKey(_) => "fuyao.missing_api_key",
            Self::MissingParam(_) => "fuyao.missing_param",
            Self::Upstream { .. } => "fuyao.upstream",
            Self::ChunkFailed(_) => "fuyao.chunk_failed",
            Self::ChunkMismatch(_) => "fuyao.chunk_mismatch",
            Self::DumpTooLarge(_) => "fuyao.dump_too_large",
            Self::DumpFailed(_) => "fuyao.dump_failed",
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
    /// 请求级参数覆盖（顶层 `params` 对象，优先级高于 config.params）。
    #[serde(default)]
    pub params: Option<Map<String, Value>>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub lookback_days: Option<i64>,
    pub adjust: Option<String>,
    pub min_interval_ms: Option<u64>,
    pub backoff_ms: Option<u64>,
    /// 端点可选参数覆盖，键值原样进 query（如 `period`/`status`/`date`/`tag_id`）。
    /// 兼容配置页历史写下的空串（`"params": ""`）——按"未设置"处理，不炸整个请求。
    #[serde(default, deserialize_with = "de_params")]
    pub params: Option<Map<String, Value>>,
}

/// `params` 容错：对象原样、空串/缺省/null 视为未设置，其他类型显式报错。
fn de_params<'de, D>(deserializer: D) -> Result<Option<Map<String, Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(other) => Err(serde::de::Error::custom(format!(
            "params 必须是对象，收到 {other}"
        ))),
    }
}

#[derive(Debug, serde::Serialize, PartialEq)]
pub struct Row {
    pub symbol: String,
    pub value: f64,
    pub event_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, f64>>,
    /// 文本字段（B651 起）：标题/摘要/链接等，按能力清单 `rows.text_fields` 原样取字符串。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_fields: Option<BTreeMap<String, String>>,
}

/// 一次 `read` 的结果：行 + 可选提示（仅当日快照在历史 as_of 下返回空行的说明）。
pub struct RunOutcome {
    pub rows: Vec<Row>,
    pub notice: Option<String>,
}

/// 解析并执行一次 `read`；成功返回行，失败返回稳定码错误。
pub async fn run(input: &str) -> Result<RunOutcome, EngineError> {
    let req: Request =
        serde_json::from_str(input).map_err(|e| EngineError::InvalidPayload(e.to_string()))?;
    if req.action != "read" {
        return Err(EngineError::InvalidAction(req.action));
    }
    let capability = resolve_capability(&req)?;
    let as_of_ms = parse_as_of(&req.as_of)?;
    validate_symbols(capability, &req.symbols)?;
    let api_key = api_key(&req.config)?;
    if let Some(notice) = current_only_notice(capability, as_of_ms, now_ms()) {
        return Ok(RunOutcome {
            rows: Vec::new(),
            notice: Some(notice),
        });
    }
    let client = FuyaoClient::new(
        req.config
            .min_interval_ms
            .unwrap_or(DEFAULT_MIN_INTERVAL_MS),
        req.config.backoff_ms.unwrap_or(DEFAULT_BACKOFF_MS),
    );
    let base = req
        .config
        .base_url
        .as_deref()
        .unwrap_or(DEFAULT_BASE)
        .to_string();
    if is_dump_download(capability) {
        return run_dump(capability, &req, &client, &base, &api_key, as_of_ms).await;
    }
    let chunks = split_symbols(capability, &req.symbols);
    let concurrency = concurrency_of(&req);
    let ctx = ChunkCtx {
        client: &client,
        base: &base,
        api_key: &api_key,
        capability,
        req: &req,
        as_of_ms,
    };
    let calls = if chunks.len() <= 1 || concurrency <= 1 {
        let mut calls = Vec::with_capacity(chunks.len());
        for chunk in &chunks {
            calls.push(fetch_chunk(&ctx, chunk).await?);
        }
        calls
    } else {
        fetch_chunks_parallel(&ctx, &chunks, concurrency).await?
    };
    let mut rows = Vec::new();
    for (chunk, result) in chunks.iter().zip(calls.iter()) {
        if !result.ok {
            return Err(EngineError::Upstream {
                code: result.code,
                http: result.http_status,
                message: result.message.clone().unwrap_or_default(),
            });
        }
        validate_chunk(capability, chunk, &result.data)?;
        rows.extend(rows_for(capability, chunk, &result.data, as_of_ms)?);
    }
    inject_adjust_label(capability, &req, &mut rows);
    rows.sort_by(|a, b| a.event_time.cmp(&b.event_time));
    Ok(RunOutcome { rows, notice: None })
}

/// dump 下载链接能力：端点固定 `/api/dump/market-dumps/<kind>/download-url`。
fn is_dump_download(capability: &Capability) -> bool {
    capability.endpoint.starts_with("/api/dump/")
}

/// dump 端点名（`/api/dump/market-dumps/<kind>/download-url` → `<kind>`）。
fn dump_kind(endpoint: &str) -> Option<&str> {
    endpoint
        .strip_prefix("/api/dump/market-dumps/")?
        .strip_suffix("/download-url")
        .filter(|kind| !kind.is_empty())
}

/// dump 下载模式的控制参数：`download` 开关、`limit`/`offset` 分页。
struct DumpControls {
    download: bool,
    limit: usize,
    offset: usize,
}

fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn dump_controls(req: &Request) -> DumpControls {
    let raw = |key: &str| -> Option<Value> {
        req.params
            .as_ref()
            .and_then(|map| map.get(key))
            .or_else(|| req.config.params.as_ref().and_then(|map| map.get(key)))
            .cloned()
    };
    let download = match raw("download") {
        Some(Value::Bool(b)) => b,
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Some(Value::Number(n)) => n.as_i64() != Some(0),
        _ => false,
    };
    let limit = raw("limit")
        .as_ref()
        .and_then(value_as_u64)
        .map(|v| v.clamp(1, crate::dump::MAX_DUMP_LIMIT as u64) as usize)
        .unwrap_or(crate::dump::DEFAULT_DUMP_LIMIT);
    let offset = raw("offset").as_ref().and_then(value_as_u64).unwrap_or(0) as usize;
    DumpControls {
        download,
        limit,
        offset,
    }
}

/// dump 能力执行：默认返回下载链接行；`params.download=true` 时下载 Parquet 并解析成数据行
/// （仅 `daily-k-10d` 与 `adjustment-factors`，10 年全量 `daily-k` 返回明确错误）。
async fn run_dump(
    capability: &Capability,
    req: &Request,
    client: &FuyaoClient,
    base: &str,
    api_key: &str,
    as_of_ms: i64,
) -> Result<RunOutcome, EngineError> {
    let controls = dump_controls(req);
    let kind = dump_kind(&capability.endpoint)
        .ok_or_else(|| EngineError::DumpFailed("无法识别 dump 类型".to_string()))?;
    if controls.download && kind == "daily-k" {
        return Err(EngineError::DumpTooLarge(
            "10 年全量日 K dump 约 184MB，插件内不下载；请不传 download 取下载链接，或改用 dump-daily-k-10d（近 10 交易日）".to_string(),
        ));
    }
    let mut params = params_for_symbols(capability, req, as_of_ms, &[]);
    if let Some(obj) = params.as_object_mut() {
        for key in ["download", "limit", "offset"] {
            obj.remove(key);
        }
    }
    let result = client
        .get(base, api_key, &capability.endpoint, &params)
        .await;
    if !result.ok {
        return Err(EngineError::Upstream {
            code: result.code,
            http: result.http_status,
            message: result.message.unwrap_or_default(),
        });
    }
    if !controls.download {
        let rows = rows_for(capability, &req.symbols, &result.data, as_of_ms)?;
        return Ok(RunOutcome { rows, notice: None });
    }
    let url = result
        .data
        .get("presigned_url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| EngineError::DumpFailed("上游未返回 presigned_url".to_string()))?;
    let bytes = client
        .download(url)
        .await
        .map_err(EngineError::DumpFailed)?;
    if bytes.len() > crate::dump::MAX_DUMP_BYTES {
        return Err(EngineError::DumpTooLarge(format!(
            "dump 文件 {} 字节超过插件上限 {}",
            bytes.len(),
            crate::dump::MAX_DUMP_BYTES
        )));
    }
    let filter: HashSet<String> = req
        .symbols
        .iter()
        .map(|symbol| symbol.trim().to_string())
        .filter(|symbol| !symbol.is_empty())
        .collect();
    let mut rows =
        crate::dump::parse_dump(kind, bytes, &filter, as_of_ms).map_err(EngineError::DumpFailed)?;
    rows.sort_by(|a, b| {
        a.event_time
            .cmp(&b.event_time)
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    let rows = rows
        .into_iter()
        .skip(controls.offset)
        .take(controls.limit)
        .collect();
    Ok(RunOutcome { rows, notice: None })
}

/// 口径标注（D-70 / PLG-15）：有 `adjust` 参数的 K 线能力，每行 `text_fields.adjust` 写入实际口径。
fn inject_adjust_label(capability: &Capability, req: &Request, rows: &mut [Row]) {
    if !capability
        .params
        .iter()
        .any(|param| param.source == "adjust")
    {
        return;
    }
    let label = req
        .config
        .adjust
        .as_deref()
        .unwrap_or(DEFAULT_ADJUST)
        .to_string();
    for row in rows {
        row.text_fields
            .get_or_insert_with(BTreeMap::new)
            .insert("adjust".to_string(), label.clone());
    }
}

/// 单只能力恰好 1 个标的；批量能力允许任意数量（按单片上限自动拆片）；横截面端点不限。
fn split_symbols(capability: &Capability, symbols: &[String]) -> Vec<Vec<String>> {
    if symbols.is_empty() {
        return vec![Vec::new()];
    }
    let max = capability.max_symbols.unwrap_or(10).max(1);
    if symbols.len() <= max {
        return vec![symbols.to_vec()];
    }
    symbols.chunks(max).map(|chunk| chunk.to_vec()).collect()
}

/// 分片并发数：`params.concurrency`（请求 params 优先于 config.params），默认 8，夹在 1..=16。
fn concurrency_of(req: &Request) -> usize {
    let raw = req
        .params
        .as_ref()
        .and_then(|map| map.get("concurrency"))
        .or_else(|| {
            req.config
                .params
                .as_ref()
                .and_then(|map| map.get("concurrency"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(8);
    raw.clamp(1, 16) as usize
}

/// 一次请求的分片取数上下文（客户端、地址、密钥、能力、请求、时点）。
struct ChunkCtx<'a> {
    client: &'a FuyaoClient,
    base: &'a str,
    api_key: &'a str,
    capability: &'a Capability,
    req: &'a Request,
    as_of_ms: i64,
}

/// 单个分片：构造参数、校验必填、发一次 GET。
async fn fetch_chunk(
    ctx: &ChunkCtx<'_>,
    chunk: &[String],
) -> Result<crate::client::CallResult, EngineError> {
    let params = params_for_symbols(ctx.capability, ctx.req, ctx.as_of_ms, chunk);
    require_params(ctx.capability, &params)?;
    Ok(ctx
        .client
        .get(ctx.base, ctx.api_key, &ctx.capability.endpoint, &params)
        .await)
}

/// 分片并行：按并发数分批起 tokio 任务，结果按原分片顺序回填（顺序确定）。
async fn fetch_chunks_parallel(
    ctx: &ChunkCtx<'_>,
    chunks: &[Vec<String>],
    concurrency: usize,
) -> Result<Vec<crate::client::CallResult>, EngineError> {
    let mut slots: Vec<Option<crate::client::CallResult>> =
        (0..chunks.len()).map(|_| None).collect();
    for window in (0..chunks.len()).collect::<Vec<_>>().chunks(concurrency) {
        let mut set = tokio::task::JoinSet::new();
        for &index in window {
            let chunk = chunks[index].clone();
            let params = params_for_symbols(ctx.capability, ctx.req, ctx.as_of_ms, &chunk);
            require_params(ctx.capability, &params)?;
            let client = ctx.client.clone();
            let base = ctx.base.to_string();
            let api_key = ctx.api_key.to_string();
            let path = ctx.capability.endpoint.to_string();
            set.spawn(async move {
                let result = client.get(&base, &api_key, &path, &params).await;
                (index, result)
            });
        }
        while let Some(joined) = set.join_next().await {
            let (index, result) = joined.map_err(|e| EngineError::ChunkFailed(e.to_string()))?;
            slots[index] = Some(result);
        }
    }
    Ok(slots
        .into_iter()
        .map(|slot| slot.expect("并行分片每个槽位都已回填"))
        .collect())
}

/// 分片返回的批量组标的必须都属于该分片请求的标的，防上游串码/串包。
fn validate_chunk(
    capability: &Capability,
    chunk: &[String],
    data: &Value,
) -> Result<(), EngineError> {
    let Some(spec) = capability.rows.as_ref() else {
        return Ok(());
    };
    if spec.kind != "batch" {
        return Ok(());
    }
    let allowed: HashSet<&str> = chunk.iter().map(String::as_str).collect();
    for group in array(data, "item") {
        let symbol = group
            .get("thscode")
            .or_else(|| group.get("ticker"))
            .and_then(Value::as_str);
        if let Some(symbol) = symbol {
            if !allowed.contains(symbol) {
                return Err(EngineError::ChunkMismatch(capability.id.clone()));
            }
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn beijing_day(ms: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.with_timezone(&shanghai()).format("%Y-%m-%d").to_string())
}

/// 仅当日快照端点：`as_of` 的北京自然日不是今天时返回空行 + 提示，
/// 避免把“今天”的快照标成历史 `as_of`（未来数据泄漏）。
fn current_only_notice(capability: &Capability, as_of_ms: i64, now_ms: i64) -> Option<String> {
    if !capability.current_only {
        return None;
    }
    let as_of_day = beijing_day(as_of_ms)?;
    let today = beijing_day(now_ms)?;
    if as_of_day == today {
        return None;
    }
    Some(format!(
        "{} 仅提供当前快照（无日期参数）；as_of 的北京自然日 {as_of_day} 不是今天 {today}，已返回空行，避免把今天的数据标成历史日期",
        capability.id
    ))
}

/// 必填参数本地校验：`required` 参数在 `params_for` 结果里缺失或为空时直接报错，
/// 不向上游发请求（上游会返回 1001，且白耗一次配额）。
fn require_params(capability: &Capability, params: &Value) -> Result<(), EngineError> {
    for param in &capability.params {
        if !param.required {
            continue;
        }
        let present = params
            .get(&param.name)
            .map(|value| match value {
                Value::Null => false,
                Value::String(text) => !text.trim().is_empty(),
                _ => true,
            })
            .unwrap_or(false);
        if !present {
            return Err(EngineError::MissingParam(param.name.clone()));
        }
    }
    Ok(())
}

/// 请求里的 `capability` 优先；缺省时取所属域的默认能力。
fn resolve_capability(req: &Request) -> Result<&'static Capability, EngineError> {
    let domain = parse_domain(&req.domain)?;
    let capability = match req.capability.as_deref() {
        Some(id) => {
            capabilities::find(id).ok_or_else(|| EngineError::CapabilityUnknown(id.to_string()))?
        }
        None => capabilities::domain_default(domain)
            .ok_or_else(|| EngineError::DomainUnsupported(req.domain.clone()))?,
    };
    if capability.status == Status::NotPublic {
        return Err(EngineError::CapabilityNotPublic(capability.id.as_str()));
    }
    if capability.domain != domain {
        return Err(EngineError::CapabilityDomainMismatch(
            capability.id.as_str(),
            req.domain.clone(),
            capability.domain.label(),
        ));
    }
    if capability.status != Status::Implemented {
        return Err(EngineError::CapabilityPending(capability.id.as_str()));
    }
    Ok(capability)
}

fn parse_domain(raw: &str) -> Result<CapabilityDomain, EngineError> {
    match raw {
        "daily" => Ok(CapabilityDomain::Daily),
        "corporate_action" => Ok(CapabilityDomain::CorporateAction),
        "tick" => Ok(CapabilityDomain::Tick),
        "fundamental" => Ok(CapabilityDomain::Fundamental),
        "fx" => Ok(CapabilityDomain::Fx),
        "macro" => Ok(CapabilityDomain::Macro),
        "index" => Ok(CapabilityDomain::Index),
        "market" => Ok(CapabilityDomain::Market),
        "special_data" => Ok(CapabilityDomain::SpecialData),
        "news" => Ok(CapabilityDomain::News),
        "fund" => Ok(CapabilityDomain::Fund),
        "futures" => Ok(CapabilityDomain::Futures),
        "options" => Ok(CapabilityDomain::Options),
        "hk_ipo" => Ok(CapabilityDomain::HkIpo),
        "meta" => Ok(CapabilityDomain::Meta),
        "dump" => Ok(CapabilityDomain::Dump),
        other => Err(EngineError::DomainUnsupported(other.to_string())),
    }
}

/// 单码端点要求恰好 1 个标的；批量端点 1..=N（超过单片上限时由 `split_symbols` 拆片）；
/// 无标的参数的横截面端点不限。
fn validate_symbols(capability: &Capability, symbols: &[String]) -> Result<(), EngineError> {
    let single = capability.params.iter().any(|p| p.source == "symbol");
    let batch = capability.params.iter().any(|p| p.source == "symbols");
    if single && symbols.len() != 1 {
        return Err(EngineError::SymbolCount(
            capability.domain.label(),
            "恰好 1".to_string(),
            symbols.len(),
        ));
    }
    if batch && symbols.is_empty() {
        return Err(EngineError::SymbolCount(
            capability.domain.label(),
            "至少 1".to_string(),
            symbols.len(),
        ));
    }
    Ok(())
}

/// 单个分片的参数构造：标的列表取该分片的 `symbols`。
fn params_for_symbols(
    capability: &Capability,
    req: &Request,
    as_of_ms: i64,
    symbols: &[String],
) -> Value {
    let (start_ms, end_ms, start_date, end_date) = window(
        as_of_ms,
        req.config.lookback_days.unwrap_or(DEFAULT_LOOKBACK_DAYS),
    );
    // 日期口径与铂书/其他插件一致：取 as_of 的 UTC 日期前缀（不是北京自然日）。
    let as_of_date = utc_date(as_of_ms);
    let as_of_day_ms = shanghai_day_ms(as_of_ms);
    let count = symbols.len();
    let symbol = symbols.first().cloned().unwrap_or_default();
    let symbols = symbols.join(",");
    // 二选一契约（thscode / thscodes）：单只走单值参数，多只走批量参数，避免上游 1004。
    let either_or = capability
        .params
        .iter()
        .any(|p| p.source == "symbol_optional")
        && capability
            .params
            .iter()
            .any(|p| p.source == "symbols_optional");
    // 二选一契约只在同时声明 symbol_optional 与 symbols_optional 时成立；
    // 只声明其中一个的能力（如快照只有 symbols_optional、异动只有 symbol_optional）有值就发。
    let single_only = !either_or || count == 1;
    let batch_only = !either_or || count > 1;
    let mut params = Map::new();
    for param in &capability.params {
        let value = match param.source.as_str() {
            "symbol" => Some(json!(symbol)),
            "symbol_optional" => (!symbol.is_empty() && single_only).then(|| json!(symbol)),
            "symbols" => Some(json!(symbols)),
            "symbols_optional" => (!symbols.is_empty() && batch_only).then(|| json!(symbols)),
            "as_of_ms" => Some(json!(as_of_ms)),
            "as_of_day_ms" => Some(json!(as_of_day_ms)),
            "as_of_date" => Some(json!(as_of_date)),
            "as_of_compact" => Some(json!(as_of_date.replace('-', ""))),
            "window_start_ms" => Some(json!(start_ms)),
            "window_end_ms" => Some(json!(end_ms)),
            "window_start_date" => Some(json!(start_date)),
            "window_end_date" => Some(json!(end_date)),
            "window_start_compact" => Some(json!(start_date.replace('-', ""))),
            "window_end_compact" => Some(json!(end_date.replace('-', ""))),
            "adjust" => Some(json!(req
                .config
                .adjust
                .as_deref()
                .unwrap_or(DEFAULT_ADJUST))),
            source if source.starts_with("const:") => Some(json!(&source[6..])),
            source if source.starts_with("config.") => config_source(&source[7..], &req.config),
            _ => None,
        };
        if let Some(value) = value {
            params.insert(param.name.clone(), value);
        }
    }
    if let Some(extra) = &req.config.params {
        for (key, value) in extra {
            params.insert(key.clone(), value.clone());
        }
    }
    if let Some(extra) = &req.params {
        for (key, value) in extra {
            params.insert(key.clone(), value.clone());
        }
    }
    Value::Object(params)
}

/// 整请求参数构造（单测/旧调用面用）：等价于用全部 `req.symbols` 构造一个分片。
#[cfg(test)]
fn params_for(capability: &Capability, req: &Request, as_of_ms: i64) -> Value {
    params_for_symbols(capability, req, as_of_ms, &req.symbols)
}

fn config_source(spec: &str, config: &Config) -> Option<Value> {
    let (key, default) = spec.split_once('|').unwrap_or((spec, ""));
    if let Some(params) = &config.params {
        if let Some(value) = params.get(key) {
            return Some(value.clone());
        }
    }
    (!default.is_empty()).then(|| json!(default))
}

fn rows_for(
    capability: &Capability,
    symbols: &[String],
    data: &Value,
    as_of_ms: i64,
) -> Result<Vec<Row>, EngineError> {
    if capability.id == "a-share/special-data/limit-up-ladder" {
        return Ok(ladder_rows(data, as_of_ms));
    }
    let spec = capability
        .rows
        .as_ref()
        .ok_or_else(|| EngineError::CapabilityMapping(capability.id.clone()))?;
    let request_symbol = symbols.first().cloned().unwrap_or_default();
    let mut records: Vec<(&Value, Option<String>)> = Vec::new();
    match spec.kind.as_str() {
        "item" => {
            for record in array(data, "item") {
                records.push((record, None));
            }
        }
        "batch" => {
            for group in array(data, "item") {
                let group_symbol = group
                    .get("thscode")
                    .or_else(|| group.get("ticker"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                for record in array(group, "item") {
                    records.push((record, group_symbol.clone()));
                }
            }
        }
        "list" => {
            for record in array(data, &spec.list_key) {
                records.push((record, None));
            }
        }
        "nested" => {
            let nested_key = spec.nested_key.as_deref().unwrap_or("item");
            for group in array(data, &spec.list_key) {
                for record in array(group, nested_key) {
                    records.push((record, None));
                }
            }
        }
        "deep" => {
            let nested_key = spec.nested_key.as_deref().unwrap_or("item");
            for group in data.as_array().into_iter().flatten() {
                for sub in array(group, &spec.list_key) {
                    for record in array(sub, nested_key) {
                        records.push((record, None));
                    }
                }
            }
        }
        "root" => {
            if let Value::Array(items) = data {
                for record in items {
                    records.push((record, None));
                }
            }
        }
        "single" => records.push((data, None)),
        _ => return Err(EngineError::CapabilityMapping(capability.id.clone())),
    }

    let lenient = matches!(spec.kind.as_str(), "list" | "single" | "root" | "nested");
    let mut rows = map_records(
        records,
        &request_symbol,
        &RowSpec {
            symbol: &spec.symbol,
            time: &spec.time,
            value: &spec.value,
            fields: &spec.fields,
            text_fields: &spec.text_fields,
            label: spec.label.as_deref(),
        },
        lenient,
        as_of_ms,
    );
    for group in &spec.extra_groups {
        let group_records = array(data, &group.list_key)
            .into_iter()
            .map(|record| (record, None))
            .collect();
        rows.extend(map_records(
            group_records,
            &request_symbol,
            &RowSpec {
                symbol: &group.symbol,
                time: &group.time,
                value: &group.value,
                fields: &group.fields,
                text_fields: &group.text_fields,
                label: group.label.as_deref(),
            },
            true,
            as_of_ms,
        ));
    }
    Ok(rows)
}

/// 行映射规格：主 `Rows` 与第二组 `RowGroup` 共用同一套字段抽取。
struct RowSpec<'a> {
    symbol: &'a str,
    time: &'a str,
    value: &'a str,
    fields: &'a [String],
    text_fields: &'a [String],
    label: Option<&'a str>,
}

fn map_records(
    records: Vec<(&Value, Option<String>)>,
    request_symbol: &str,
    spec: &RowSpec,
    lenient_time: bool,
    as_of_ms: i64,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (record, group_symbol) in records {
        if !record.is_object() {
            continue;
        }
        let symbol = group_symbol.unwrap_or_else(|| {
            if spec.symbol == "request" {
                request_symbol.to_string()
            } else {
                record
                    .get(spec.symbol)
                    .and_then(symbol_text)
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| request_symbol.to_string())
            }
        });
        let event_time = if spec.time == "as_of" {
            utc_ms(as_of_ms)
        } else {
            match record.get(spec.time).and_then(normalize_time) {
                Some(time) => time,
                None if lenient_time => format_ms(as_of_ms),
                None => continue,
            }
        };
        let event_ms = match parse_as_of(&event_time) {
            Ok(ms) => ms,
            Err(_) => continue,
        };
        if event_ms > as_of_ms {
            continue;
        }
        let value = if spec.value == "presence" {
            1.0
        } else {
            match record.get(spec.value).and_then(as_f64) {
                Some(value) => value,
                None => continue,
            }
        };
        let mut fields = BTreeMap::new();
        for name in spec.fields {
            if name.as_str() == spec.value
                || name.as_str() == spec.time
                || name.as_str() == spec.symbol
            {
                continue;
            }
            if let Some(value) = record.get(name).and_then(as_f64) {
                fields.insert(name.clone(), value);
            }
        }
        let mut texts = BTreeMap::new();
        for name in spec.text_fields {
            if name.as_str() == spec.value
                || name.as_str() == spec.time
                || name.as_str() == spec.symbol
            {
                continue;
            }
            match record.get(name) {
                Some(Value::String(text)) if !text.is_empty() => {
                    texts.insert(name.clone(), text.clone());
                }
                Some(value @ (Value::Array(_) | Value::Object(_))) => {
                    texts.insert(
                        name.clone(),
                        serde_json::to_string(value).unwrap_or_default(),
                    );
                }
                _ => {}
            }
        }
        if let Some(label) = spec.label {
            texts.insert("group".to_string(), label.to_string());
        }
        rows.push(Row {
            symbol,
            value,
            event_time,
            fields: (!fields.is_empty()).then_some(fields),
            text_fields: (!texts.is_empty()).then_some(texts),
        });
    }
    rows
}

/// 连板天梯：`item[]` 按交易日分天，`boards` 是 6 个板位数组的嵌套对象；
/// 展开成「每只股票一行」，板位名隐含在 board_num 中，保留 ticker/name/sign_level。
fn ladder_rows(data: &Value, as_of_ms: i64) -> Vec<Row> {
    const BOARDS: [&str; 6] = [
        "two_board",
        "three_board",
        "four_board",
        "five_board",
        "six_board",
        "seven_over",
    ];
    let mut rows = Vec::new();
    for day in data
        .get("item")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(event_time) = day.get("date").and_then(normalize_time) else {
            continue;
        };
        let Ok(event_ms) = parse_as_of(&event_time) else {
            continue;
        };
        if event_ms > as_of_ms {
            continue;
        }
        let Some(boards) = day.get("boards").and_then(Value::as_object) else {
            continue;
        };
        for board_key in BOARDS {
            let Some(stocks) = boards.get(board_key).and_then(Value::as_array) else {
                continue;
            };
            for stock in stocks {
                let symbol = stock
                    .get("thscode")
                    .and_then(symbol_text)
                    .or_else(|| stock.get("ticker").and_then(symbol_text))
                    .unwrap_or_default();
                if symbol.is_empty() {
                    continue;
                }
                let mut fields = BTreeMap::new();
                if let Some(level) = stock.get("sign_level").and_then(as_f64) {
                    fields.insert("sign_level".to_string(), level);
                }
                let mut texts = BTreeMap::new();
                for key in ["ticker", "name"] {
                    if let Some(text) = stock
                        .get(key)
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                    {
                        texts.insert(key.to_string(), text.to_string());
                    }
                }
                rows.push(Row {
                    symbol,
                    value: stock.get("board_num").and_then(as_f64).unwrap_or(0.0),
                    event_time: event_time.clone(),
                    fields: (!fields.is_empty()).then_some(fields),
                    text_fields: (!texts.is_empty()).then_some(texts),
                });
            }
        }
    }
    rows
}

fn array<'a>(data: &'a Value, key: &str) -> Vec<&'a Value> {
    data.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

fn symbol_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// 时间字段归一成 `YYYY-MM-DDTHH:MM:SS`；数字按毫秒戳，日期字符串补零点。
fn normalize_time(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => number.as_i64().map(format_ms),
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            if text.len() >= 19 && text.as_bytes()[10] == b'T' {
                let head = &text[..19];
                if head.ends_with("00:00:00") {
                    return Some(head.to_string());
                }
                if let Ok(naive) = NaiveDateTime::parse_from_str(head, "%Y-%m-%dT%H:%M:%S") {
                    let utc = Utc.from_utc_datetime(&naive) - chrono::Duration::hours(8);
                    return Some(utc.format("%Y-%m-%dT%H:%M:%S").to_string());
                }
                return Some(head.to_string());
            }
            if text.len() >= 19 && text.as_bytes()[10] == b' ' {
                let head = &text[..19];
                if head.ends_with("00:00:00") {
                    return Some(format!("{}T00:00:00", &head[..10]));
                }
                if let Ok(naive) = NaiveDateTime::parse_from_str(head, "%Y-%m-%d %H:%M:%S") {
                    let utc = Utc.from_utc_datetime(&naive) - chrono::Duration::hours(8);
                    return Some(utc.format("%Y-%m-%dT%H:%M:%S").to_string());
                }
                return Some(format!("{}T00:00:00", &head[..10]));
            }
            if text.len() == 10 && text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' {
                return Some(format!("{text}T00:00:00"));
            }
            if text.len() == 8 && text.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!(
                    "{}-{}-{}T00:00:00",
                    &text[..4],
                    &text[4..6],
                    &text[6..8]
                ));
            }
            if let Ok(ms) = text.parse::<i64>() {
                return Some(format_ms(ms));
            }
            None
        }
        _ => None,
    }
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

pub(crate) fn parse_as_of(raw: &str) -> Result<i64, EngineError> {
    let naive = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| {
            NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
                .map(|date| date.and_hms_opt(0, 0, 0).expect("00:00:00 合法"))
        })
        .map_err(|_| EngineError::InvalidAsOf)?;
    Ok(Utc.from_utc_datetime(&naive).timestamp_millis())
}

pub(crate) fn format_ms(ms: i64) -> String {
    match DateTime::<Utc>::from_timestamp_millis(ms) {
        Some(dt) => {
            let sh = dt.with_timezone(&shanghai());
            if sh.time() == NaiveTime::MIN {
                return format!("{}T00:00:00", sh.format("%Y-%m-%d"));
            }
            dt.format("%Y-%m-%dT%H:%M:%S").to_string()
        }
        None => String::new(),
    }
}

/// `[as_of - lookback_days, as_of]` 窗口：行情用毫秒时间戳，日期接口用 as_of 的 UTC 日期。
fn window(as_of_ms: i64, lookback_days: i64) -> (i64, i64, String, String) {
    let as_of =
        DateTime::<Utc>::from_timestamp_millis(as_of_ms).expect("as_of 由本模块解析，必然合法");
    let start = as_of - chrono::Duration::days(lookback_days.max(0));
    (
        start.timestamp_millis(),
        as_of.timestamp_millis(),
        start.format("%Y-%m-%d").to_string(),
        as_of.format("%Y-%m-%d").to_string(),
    )
}

/// as_of 的 UTC 日期（`YYYY-MM-DD`），与其他插件的 `as_of[:10]` 口径一致。
fn utc_date(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// 上游交易日毫秒戳（Asia/Shanghai 00:00:00）：取 as_of 的 UTC 日期，再换成该日的上海零点。
fn shanghai_day_ms(ms: i64) -> i64 {
    let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) else {
        return 0;
    };
    let day = dt.format("%Y-%m-%d").to_string();
    NaiveDate::parse_from_str(&day, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|naive| Utc.from_utc_datetime(&naive).timestamp_millis() - 8 * 3_600_000)
        .unwrap_or(0)
}

/// UTC 时间戳格式（`YYYY-MM-DDTHH:MM:SS`），用于 `time == "as_of"` 的横截面行。
fn utc_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_tolerates_empty_params_string() {
        let cfg: Config = serde_json::from_str(r#"{"params": "", "adjust": "none"}"#)
            .expect("空串 params 不应导致配置解析失败");
        assert!(cfg.params.is_none());
        let cfg: Config =
            serde_json::from_str(r#"{"params": {"period": "1y"}}"#).expect("对象 params 正常解析");
        assert_eq!(cfg.params.unwrap()["period"], json!("1y"));
    }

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
        assert_eq!(
            (start_date.as_str(), end_date.as_str()),
            ("2026-12-06", "2026-12-11")
        );
        assert_eq!(end_ms, as_of);
        assert_eq!(start_ms, as_of - 5 * 86_400_000);
    }

    fn req(domain: &str, capability: Option<&str>) -> Request {
        Request {
            action: "read".to_string(),
            domain: domain.to_string(),
            capability: capability.map(str::to_string),
            as_of: "2026-12-11".to_string(),
            symbols: vec!["600519.SH".to_string()],
            config: Config::default(),
            params: None,
        }
    }

    #[test]
    fn request_params_override_config_params() {
        let mut request = req(
            "special_data",
            Some("a-share/special-data/hot-stock-list-history"),
        );
        request.config.params = Some(Map::from_iter([("date".to_string(), json!("2026-12-10"))]));
        request.params = Some(Map::from_iter([("date".to_string(), json!("2026-12-09"))]));
        let cap = resolve_capability(&request).unwrap();
        let as_of_ms = parse_as_of(&request.as_of).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["date"], json!("2026-12-09"));
    }

    #[test]
    fn domain_default_resolves_to_capability() {
        let cap = resolve_capability(&req("daily", None)).unwrap();
        assert_eq!(cap.id, "a-share/prices/historical");
        let cap = resolve_capability(&req("special_data", None)).unwrap();
        assert_eq!(cap.id, "a-share/special-data/limit-up-pool");
    }

    #[test]
    fn meta_tickers_search_resolves_to_implemented() {
        let cap = resolve_capability(&req("meta", Some("meta/tickers/search"))).unwrap();
        assert_eq!(cap.status, Status::Implemented);
        assert!(cap.rows.is_some());
        let cap = resolve_capability(&req("daily", Some("a-share/prices/dump-daily-k"))).unwrap();
        assert_eq!(cap.status, Status::Implemented);
    }

    #[test]
    fn client_only_capability_is_rejected() {
        let err =
            resolve_capability(&req("daily", Some("@a-share/capital-flow/snapshot"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_not_public");
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let err = resolve_capability(&req("daily", Some("a-share/nope"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_unknown");
    }

    #[test]
    fn capability_domain_mismatch_is_rejected() {
        let err =
            resolve_capability(&req("daily", Some("a-share/financials/indicators"))).unwrap_err();
        assert_eq!(err.code(), "fuyao.capability_domain_mismatch");
    }

    #[test]
    fn multi_field_rows_keep_fields_and_pit() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        let cap = capabilities::find("a-share/prices/historical").unwrap();
        let data = json!({"item": [
            {"date_ms": as_of - 86_400_000, "close_price": 10.5, "open_price": 10.0, "volume": 100},
            {"date_ms": as_of + 86_400_000, "close_price": 99.0},
        ]});
        let rows = rows_for(cap, &["600519.SH".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, 10.5);
        let fields = rows[0].fields.as_ref().unwrap();
        assert_eq!(fields.get("open_price"), Some(&10.0));
        assert_eq!(fields.get("volume"), Some(&100.0));
    }

    /// 7×24 快讯行（B651）：文本字段原样带出，时间用上游真实字段 create_time_ms（毫秒折 UTC）。
    #[test]
    fn list_rows_carry_text_fields_and_real_time() {
        let as_of = parse_as_of("2026-12-27T12:00:00").unwrap();
        let cap = capabilities::find("news/flash/list").unwrap();
        let data = json!({"items": [{
            "id": "5973107",
            "seq": "683307493",
            "title": "地平线机器人：与比亚迪订立战略合作框架协议",
            "summary": "地平线机器人在港交所公告",
            "encoded_url": "https://news.10jqka.com.cn/20261227/485f6709006697",
            "create_time_ms": 1_798_371_670_000_i64,
            "update_time_ms": 1_798_371_676_000_i64,
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "683307493");
        assert_eq!(rows[0].event_time, "2026-12-27T11:41:10");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(
            texts.get("title").unwrap(),
            "地平线机器人：与比亚迪订立战略合作框架协议"
        );
        assert_eq!(texts.get("summary").unwrap(), "地平线机器人在港交所公告");
        assert!(texts
            .get("encoded_url")
            .unwrap()
            .starts_with("https://news.10jqka.com.cn/"));
    }

    /// 涨停池必须带出涨停原因原文（历史上游 date_ms 可取；旧铂书已实测）。
    #[test]
    fn limit_up_pool_rows_carry_reason_text() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        let data = json!({"item": [{
            "thscode": "002058.SZ",
            "last_price": 12.3,
            "open_times": 1,
            "continue_day_cnt": 4,
            "limit_up_reason": "固态电池+铝塑膜+电池客户",
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "002058.SZ");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(
            texts.get("limit_up_reason").unwrap(),
            "固态电池+铝塑膜+电池客户"
        );
    }

    /// 个股异动原因：正文/标签/关键词都要带出；数组字段转 JSON 文本。
    #[test]
    fn anomaly_rows_carry_analysis_and_keywords() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/anomaly-analysis-stock").unwrap();
        let data = json!({"item": [{
            "thscode": "600519.SH",
            "stock_name": "贵州茅台",
            "tag_name": "大涨",
            "analysis_content": "公司股价出现异动，相关解读内容以服务端快照为准。",
            "keyword_list": ["白酒", "消费"],
        }]});
        let rows = rows_for(cap, &["600519.SH".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "600519.SH");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("tag_name").unwrap(), "大涨");
        assert!(texts.get("analysis_content").unwrap().contains("异动"));
        assert_eq!(texts.get("keyword_list").unwrap(), r#"["白酒","消费"]"#);
    }

    #[test]
    fn batch_rows_use_group_symbol() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        let cap = capabilities::find("a-share/prices/historical-batch").unwrap();
        let data = json!({"item": [
            {"thscode": "600519.SH", "timestamp": as_of, "item": [{"date_ms": as_of - 1, "close_price": 10.5}]},
            {"thscode": "000001.SZ", "timestamp": as_of, "item": [{"date_ms": as_of - 2, "close_price": 7.0}]},
        ]});
        let rows = rows_for(
            cap,
            &["600519.SH".to_string(), "000001.SZ".to_string()],
            &data,
            as_of,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .any(|row| row.symbol == "600519.SH" && row.value == 10.5));
        assert!(rows
            .iter()
            .any(|row| row.symbol == "000001.SZ" && row.value == 7.0));
    }

    #[test]
    fn cross_sectional_rows_use_as_of() {
        let as_of = parse_as_of("2026-12-11T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        let data =
            json!({"item": [{"thscode": "600519.SH", "last_price": 1277.8, "open_times": 2}]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_time, "2026-12-11T15:00:00");
        assert_eq!(
            rows[0].fields.as_ref().unwrap().get("open_times"),
            Some(&2.0)
        );
    }

    #[test]
    fn time_strings_normalize_to_contract() {
        assert_eq!(
            normalize_time(&json!("2026-09-10")).as_deref(),
            Some("2026-09-10T00:00:00")
        );
        assert_eq!(
            normalize_time(&json!("20260910")).as_deref(),
            Some("2026-09-10T00:00:00")
        );
        assert_eq!(
            normalize_time(&json!("2026-09-10T09:30:00")).as_deref(),
            Some("2026-09-10T01:30:00")
        );
        assert_eq!(
            normalize_time(&json!("2026-12-04 10:43:34")).as_deref(),
            Some("2026-12-04T02:43:34")
        );
    }

    #[test]
    fn symbol_count_is_enforced_per_capability() {
        let single = capabilities::find("a-share/prices/historical").unwrap();
        assert!(validate_symbols(single, &[]).is_err());
        assert!(validate_symbols(single, &["600519.SH".into(), "000001.SZ".into()]).is_err());
        let batch = capabilities::find("a-share/prices/historical-batch").unwrap();
        assert!(validate_symbols(batch, &[]).is_err());
        assert!(validate_symbols(batch, &["600519.SH".into()]).is_ok());
        let none = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        assert!(validate_symbols(none, &[]).is_ok());
    }

    #[test]
    fn fixed_default_params_match_doc_contract() {
        let as_of_ms = parse_as_of("2026-12-11").unwrap();
        let mut request = req(
            "special_data",
            Some("a-share/special-data/abnormal-monitor-list"),
        );
        request.symbols.clear();
        let cap = resolve_capability(&request).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["state"], json!("current"));
        assert_eq!(params["size"], json!("30"));

        let mut request = req("news", Some("news/topic/hot-list"));
        request.symbols.clear();
        let cap = resolve_capability(&request).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["limit"], json!("10"));

        let request = req("news", Some("news/stock/timeline-list"));
        let cap = resolve_capability(&request).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["offset"], json!("first"));

        let mut request = req("news", Some("news/anomaly/analysis"));
        request.symbols.clear();
        let cap = resolve_capability(&request).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["begin_date"], json!("2026-12-06"));
        assert_eq!(params["end_date"], json!("2026-12-11"));
        assert!(!params.as_object().unwrap().contains_key("thscode"));
        request.symbols = vec!["300033.SZ".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["thscode"], json!("300033.SZ"));

        let mut request = req("special_data", Some("a-share/special-data/limit-up-ladder"));
        request.symbols.clear();
        let cap = resolve_capability(&request).unwrap();
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params, json!({}));
    }

    #[test]
    fn news_anomaly_rows_carry_content_id_and_time() {
        let as_of = parse_as_of("2026-12-27T12:00:00").unwrap();
        let cap = capabilities::find("news/anomaly/analysis").unwrap();
        let data = json!({"items": [{
            "analysis_id": "22017513",
            "domain": "FUTURES",
            "analysis_content": "AI算力需求预期",
            "key_word_list": ["AI算力需求预期", "低库存"],
            "anomaly_type": null,
            "tag_code": "SHARP_RISE",
            "tag_name": "大涨",
            "link_url": "https://flow.10jqka.com.cn/app/anomaly_analysis/",
            "create_time": 1_798_371_670_000_i64,
            "last_anomaly_time": 1_798_371_000_000_i64,
            "first_publish_time": 1_798_372_000_000_i64,
            "tag_code_update_time": 1_798_371_670_000_i64,
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "22017513");
        assert_eq!(rows[0].event_time, "2026-12-27T11:41:10");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("tag_name").unwrap(), "大涨");
        assert!(texts.get("analysis_content").unwrap().contains("AI算力"));
        assert_eq!(
            texts.get("key_word_list").unwrap(),
            r#"["AI算力需求预期","低库存"]"#
        );
        assert_eq!(
            texts.get("link_url").unwrap(),
            "https://flow.10jqka.com.cn/app/anomaly_analysis/"
        );
        let fields = rows[0].fields.as_ref().unwrap();
        assert_eq!(
            fields.get("tag_code_update_time"),
            Some(&1_798_371_670_000.0)
        );
    }

    #[test]
    fn flash_refresh_rows_carry_text_and_create_time() {
        let as_of = parse_as_of("2026-12-27T12:00:00").unwrap();
        let cap = capabilities::find("news/flash/refresh").unwrap();
        let data = json!({"items": [{
            "seq": "683307494",
            "title": "刷新快讯",
            "summary": "摘要",
            "encoded_url": "https://news.10jqka.com.cn/20261227/abc",
            "create_time_ms": 1_798_371_670_000_i64,
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "683307494");
        assert_eq!(rows[0].event_time, "2026-12-27T11:41:10");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("title").unwrap(), "刷新快讯");
        assert_eq!(texts.get("summary").unwrap(), "摘要");
        assert!(texts.get("encoded_url").unwrap().starts_with("https://"));
    }

    #[test]
    fn limit_up_ladder_rows_expand_boards() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/limit-up-ladder").unwrap();
        let data = json!({"item": [
            {"date": "20261224", "boards": {
                "two_board": [
                    {"thscode": "603986.SH", "ticker": "603986", "name": "兆易创新", "board_num": 2, "seal_nextday": null, "sign_level": 1},
                    {"thscode": "000001.SZ", "ticker": "000001", "name": "平安银行", "board_num": 2, "seal_nextday": true, "sign_level": 2},
                ],
                "three_board": [
                    {"thscode": "600519.SH", "ticker": "600519", "name": "贵州茅台", "board_num": 3, "seal_nextday": false, "sign_level": 3},
                ],
                "four_board": [], "five_board": [], "six_board": [], "seven_over": [],
            }},
            {"date": "20261226", "boards": {
                "two_board": [{"thscode": "300750.SZ", "ticker": "300750", "name": "宁德时代", "board_num": 2, "sign_level": 1}],
            }},
        ]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows
            .iter()
            .all(|row| row.event_time == "2026-12-24T00:00:00"));
        let first = rows.iter().find(|row| row.symbol == "603986.SH").unwrap();
        assert_eq!(first.value, 2.0);
        assert_eq!(
            first.text_fields.as_ref().unwrap().get("name").unwrap(),
            "兆易创新"
        );
        assert_eq!(
            first.text_fields.as_ref().unwrap().get("ticker").unwrap(),
            "603986"
        );
        assert_eq!(first.fields.as_ref().unwrap().get("sign_level"), Some(&1.0));
        assert!(rows.iter().all(|row| row.symbol != "300750.SZ"));
    }

    #[test]
    fn news_topic_hot_list_rows_carry_id_text_and_source_time() {
        let as_of = parse_as_of("2026-12-27T12:00:00").unwrap();
        let cap = capabilities::find("news/topic/hot-list").unwrap();
        let data = json!({"items": [
            {
                "id": "5093",
                "title": "MiniMax M4 发布：2.74万亿参数，显存压力转给SSD",
                "cover": "http://u.thsi.cn/imgsrc/news/a.jpg",
                "url": "https://news.10jqka.com.cn/deep-topic/topic/dt_1",
                "type": "DEEP_TOPIC",
                "seo_key": null,
                "propagation_chain": "显存瓶颈->SSD扩容->存储链量升",
                "important_flag": 1,
                "pinned_flag": 1,
                "pin_label": "架构升级！",
                "source_created_at": "2026-12-04 10:43:34",
                "source_updated_at": "2026-12-04 10:45:09",
            },
            {
                "id": "5033",
                "title": "未来专题",
                "cover": null,
                "url": "https://news.10jqka.com.cn/deep-topic/topic/dt_2",
                "type": "DEEP_TOPIC",
                "seo_key": null,
                "propagation_chain": null,
                "important_flag": 0,
                "pinned_flag": 0,
                "pin_label": "",
                "source_created_at": "2026-12-28 10:00:00",
                "source_updated_at": "2026-12-28 10:01:00",
            },
        ]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "5093");
        assert_eq!(rows[0].event_time, "2026-12-04T02:43:34");
        let fields = rows[0].fields.as_ref().unwrap();
        assert_eq!(fields.get("important_flag"), Some(&1.0));
        assert_eq!(fields.get("pinned_flag"), Some(&1.0));
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(
            texts.get("title").unwrap(),
            "MiniMax M4 发布：2.74万亿参数，显存压力转给SSD"
        );
        assert_eq!(
            texts.get("cover").unwrap(),
            "http://u.thsi.cn/imgsrc/news/a.jpg"
        );
        assert_eq!(
            texts.get("url").unwrap(),
            "https://news.10jqka.com.cn/deep-topic/topic/dt_1"
        );
        assert_eq!(texts.get("type").unwrap(), "DEEP_TOPIC");
        assert_eq!(
            texts.get("propagation_chain").unwrap(),
            "显存瓶颈->SSD扩容->存储链量升"
        );
        assert_eq!(texts.get("pin_label").unwrap(), "架构升级！");
        assert_eq!(
            texts.get("source_updated_at").unwrap(),
            "2026-12-04 10:45:09"
        );
        assert!(!texts.contains_key("seo_key"));
    }

    #[test]
    fn nav_volatility_rows_map_rsi() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("fund/performance/nav-volatility").unwrap();
        let data = json!({"item": [
            {"thscode": "510300.SH", "rsi": 0.6589},
            {"thscode": "158001.SZ", "rsi": 0.4504},
        ]});
        let rows = rows_for(
            cap,
            &["510300.SH".to_string(), "158001.SZ".to_string()],
            &data,
            as_of,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].symbol, "510300.SH");
        assert_eq!(rows[0].value, 0.6589);
        assert_eq!(rows[0].event_time, "2026-12-25T15:00:00");
    }

    #[test]
    fn meta_tickers_search_rows_carry_text_fields() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("meta/tickers/search").unwrap();
        let data = json!({"item": [{
            "thscode": "601318.SH",
            "ticker": "601318",
            "name": "中国平安",
            "exchange": "SH",
            "asset_type": "a-share",
            "currency": "CNY",
            "list_date": "2007-03-01",
            "end_date": null,
            "last_trade_date": null,
            "last_delivery_date": null,
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "601318.SH");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("name").unwrap(), "中国平安");
        assert_eq!(texts.get("exchange").unwrap(), "SH");
        assert_eq!(texts.get("list_date").unwrap(), "2007-03-01");
        assert!(!texts.contains_key("end_date"));
    }

    #[test]
    fn market_dump_download_url_rows_carry_presigned_link() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/prices/dump-daily-k").unwrap();
        let data = json!({
            "presigned_url": "https://o.thsi.cn/x.parquet?sig=1",
            "presigned_url_expires_at": "2026-12-29T07:36:57+08:00",
            "expires_in_seconds": 300,
        });
        let rows = rows_for(cap, &["daily-k".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "daily-k");
        assert_eq!(rows[0].value, 300.0);
        assert_eq!(rows[0].event_time, "2026-12-25T15:00:00");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(
            texts.get("presigned_url").unwrap(),
            "https://o.thsi.cn/x.parquet?sig=1"
        );
        assert_eq!(
            texts.get("presigned_url_expires_at").unwrap(),
            "2026-12-29T07:36:57+08:00"
        );
    }

    #[test]
    fn batch_symbol_limits_follow_doc_per_capability() {
        let hundred: Vec<String> = (0..100).map(|i| format!("{i:06}.SZ")).collect();
        let auction = capabilities::find("a-share/auction/snapshot").unwrap();
        assert!(validate_symbols(auction, &hundred).is_ok());
        let mut too_many = hundred.clone();
        too_many.push("000001.SZ".to_string());
        // 超过单片上限不再报错：按能力上限拆片（100 + 1）。
        assert!(validate_symbols(auction, &too_many).is_ok());
        let chunks = split_symbols(auction, &too_many);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 100);
        assert_eq!(chunks[1].len(), 1);
        let anomaly = capabilities::find("a-share/special-data/anomaly-analysis-stock").unwrap();
        let fifty: Vec<String> = (0..50).map(|i| format!("{i:06}.SZ")).collect();
        assert_eq!(split_symbols(anomaly, &fifty).len(), 1);
        assert_eq!(split_symbols(anomaly, &hundred).len(), 2);
        let drawdowns = capabilities::find("fund/performance/drawdowns").unwrap();
        assert!(validate_symbols(drawdowns, &[]).is_ok());
        assert_eq!(split_symbols(drawdowns, &hundred[..20]).len(), 1);
        assert_eq!(split_symbols(drawdowns, &hundred[..21]).len(), 2);
    }

    #[test]
    fn fund_performance_drawdowns_choose_single_or_batch_param() {
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("fund/performance/drawdowns").unwrap();
        let mut request = req("fund", Some("fund/performance/drawdowns"));
        request.symbols = vec!["510300.SH".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["thscode"], json!("510300.SH"));
        assert!(!params.as_object().unwrap().contains_key("thscodes"));
        request.symbols = vec!["510300.SH".to_string(), "159915.SZ".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["thscodes"], json!("510300.SH,159915.SZ"));
        assert!(!params.as_object().unwrap().contains_key("thscode"));
    }

    #[test]
    fn bool_fields_map_to_one_and_zero() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        let data = json!({"item": [{
            "thscode": "603986.SH",
            "last_price": 118.23,
            "is_st": false,
            "is_new": true,
        }]});
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        let fields = rows[0].fields.as_ref().unwrap();
        assert_eq!(fields.get("is_st"), Some(&0.0));
        assert_eq!(fields.get("is_new"), Some(&1.0));
    }

    #[test]
    fn fund_quota_rows_keep_string_values_as_text() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("fund/quota/list").unwrap();
        let data = json!([{
            "name": "remen",
            "sub_tab": [{"name": "all", "fund_list": [{
                "thscode": "539001.OF",
                "fund_name": "建信纳斯达克100",
                "quota": "10.00",
                "year": "16.21",
                "classify": ["A", "C"],
            }]}],
        }]);
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "539001.OF");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("quota").unwrap(), "10.00");
        assert_eq!(texts.get("fund_name").unwrap(), "建信纳斯达克100");
        assert_eq!(texts.get("classify").unwrap(), r#"["A","C"]"#);
    }

    #[test]
    fn notice_list_rows_use_date_and_text_fields() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("news/notice/list").unwrap();
        let data = json!({"items": [{
            "seq": "60233885",
            "guid": "4614ce997a1a1ae",
            "title": "同花顺：2026年三季度报告",
            "time": "1.792685248233885E9",
            "date": "2026-10-23",
            "type": null,
            "pc_url": "http://news.10jqka.com.cn/field/sn/20261023/60233885.shtml",
            "note_type": "001001001002001",
        }], "total": 1041, "is_classify": true});
        let rows = rows_for(cap, &["300033.SZ".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].symbol, "300033.SZ");
        assert_eq!(rows[0].event_time, "2026-10-23T00:00:00");
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("title").unwrap(), "同花顺：2026年三季度报告");
        assert_eq!(texts.get("seq").unwrap(), "60233885");
    }

    #[test]
    fn financials_indicators_keep_nested_abilities_as_text() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/financials/indicators").unwrap();
        let data = json!({
            "thscode": "300033.SZ",
            "report": "2025-1",
            "abilities": [{"ability": "growth", "indicators": [{"index_id": "total_assets_growth_ratio", "value": "-16.0031"}]}],
        });
        let rows = rows_for(cap, &["300033.SZ".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 1);
        let texts = rows[0].text_fields.as_ref().unwrap();
        assert_eq!(texts.get("report").unwrap(), "2025-1");
        assert!(texts
            .get("abilities")
            .unwrap()
            .contains("total_assets_growth_ratio"));
    }

    #[test]
    fn dragon_tiger_list_hot_money_items_become_second_group() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/dragon-tiger-list").unwrap();
        let data = json!({
            "board_type": "all",
            "trade_date": "2026-12-25",
            "stock_items": [{
                "thscode": "002407.SZ",
                "ticker": "002407",
                "name": "多氟多",
                "change": 0.09994,
                "net_value": 1786253128.23,
                "net_rate": 0.119,
                "hot_rank": 2,
                "buy_value": 2674755016.05,
                "sell_value": 888501887.82,
                "limit_reason": "半导体级氢氟酸涨价",
                "range_days": 3,
            }],
            "hot_money_items": [{
                "name": "温州帮",
                "buying": 190617470.76,
                "rows": [{"thscode": "002045.SZ", "name": "国光电器", "net_value": 135458310.69}],
            }],
        });
        let rows = rows_for(cap, &[], &data, as_of).unwrap();
        assert_eq!(rows.len(), 2);
        let stock = rows.iter().find(|row| row.symbol == "002407.SZ").unwrap();
        assert_eq!(stock.value, 1786253128.23);
        let hot = rows.iter().find(|row| row.symbol == "温州帮").unwrap();
        assert_eq!(hot.value, 190617470.76);
        assert_eq!(hot.event_time, "2026-12-25T15:00:00");
        let texts = hot.text_fields.as_ref().unwrap();
        assert!(texts.get("rows").unwrap().contains("002045.SZ"));
        assert_eq!(texts.get("group").unwrap(), "hot_money");
        let stock_texts = stock.text_fields.as_ref().unwrap();
        assert_eq!(stock_texts.get("group").unwrap(), "stock");
    }

    #[test]
    fn contract_historical_average_item_becomes_second_group() {
        let as_of = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("futures/positions/contract-historical").unwrap();
        let data = json!({
            "start_date": "2026-12-01",
            "end_date": "2026-12-25",
            "position_item": [{
                "date": "2026-12-25",
                "thscode": "IC2703.CFE",
                "ticker": "IC2703",
                "company_name": "瑞奇期货",
                "volume": 100,
                "net_position": 10,
                "net_position_change": 5,
            }],
            "average_item": [{
                "date": "2026-12-25",
                "company_long_avg": 5800.5,
                "company_short_avg": 5900.25,
            }],
        });
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let params = params_for(
            cap,
            &req("futures", Some("futures/positions/contract-historical")),
            as_of_ms,
        );
        assert_eq!(params["start_date"], json!("2026-12-20"));
        let rows = rows_for(cap, &["IC2703.CFE".to_string()], &data, as_of).unwrap();
        assert_eq!(rows.len(), 2);
        let position = rows.iter().find(|row| row.value == 10.0).unwrap();
        assert_eq!(position.symbol, "IC2703.CFE");
        let average = rows.iter().find(|row| row.value == 5800.5).unwrap();
        assert_eq!(average.symbol, "IC2703.CFE");
        assert_eq!(average.event_time, "2026-12-25T00:00:00");
        assert_eq!(
            average.text_fields.as_ref().unwrap().get("group").unwrap(),
            "average"
        );
        assert_eq!(
            position.text_fields.as_ref().unwrap().get("group").unwrap(),
            "position"
        );
        assert_eq!(
            average.fields.as_ref().unwrap().get("company_short_avg"),
            Some(&5900.25)
        );
    }

    #[test]
    fn required_param_missing_is_rejected_locally() {
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let cap = capabilities::find("a-share/financials/indicators").unwrap();
        let mut request = req("fundamental", Some("a-share/financials/indicators"));
        let params = params_for(cap, &request, as_of_ms);
        let err = require_params(cap, &params).unwrap_err();
        assert_eq!(err.code(), "fuyao.missing_param");
        assert!(err.to_string().contains("report"));
        request.params = Some(Map::from_iter([("report".to_string(), json!("2025-1"))]));
        let params = params_for(cap, &request, as_of_ms);
        assert!(require_params(cap, &params).is_ok());
        assert_eq!(params["report"], json!("2025-1"));
        request.params = None;
        request.config.params = Some(Map::from_iter([("report".to_string(), json!("2024-4"))]));
        let params = params_for(cap, &request, as_of_ms);
        assert!(require_params(cap, &params).is_ok());
        assert_eq!(params["report"], json!("2024-4"));
    }

    #[test]
    fn current_only_gate_blocks_historical_as_of() {
        let cap = capabilities::find("a-share/prices/snapshot").unwrap();
        let as_of = parse_as_of("2026-12-25T12:00:00").unwrap();
        let now = parse_as_of("2026-12-29T01:00:00").unwrap();
        let notice = current_only_notice(cap, as_of, now).expect("历史 as_of 应拦截");
        assert!(notice.contains("2026-12-25"), "{notice}");
        assert!(notice.contains("2026-12-29"), "{notice}");
        assert!(current_only_notice(cap, now, now).is_none());
        // 北京自然日口径：2026-12-28T20:00Z = 北京 12-29 04:00，与 now 同日，放行。
        let late_utc = parse_as_of("2026-12-28T20:00:00").unwrap();
        assert!(current_only_notice(cap, late_utc, now).is_none());
        let other = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        assert!(current_only_notice(other, as_of, now).is_none());
    }

    #[test]
    fn date_params_use_utc_date_prefix() {
        // as_of 2026-12-25T20:00:00Z（北京 12-26 04:00）仍按 UTC 日期 2026-12-25 取数，
        // 与铂书/其他插件的 as_of[:10] 口径一致。
        let as_of_ms = parse_as_of("2026-12-25T20:00:00").unwrap();
        let pool = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        let request = req("special_data", Some("a-share/special-data/limit-up-pool"));
        let params = params_for(pool, &request, as_of_ms);
        // 交易日毫秒戳 = 2026-12-25 的上海零点 = 2026-12-24T16:00:00Z
        assert_eq!(
            params["date_ms"],
            json!(parse_as_of("2026-12-24T16:00:00").unwrap())
        );
        let dragon = capabilities::find("a-share/special-data/dragon-tiger-list").unwrap();
        let request = req(
            "special_data",
            Some("a-share/special-data/dragon-tiger-list"),
        );
        let params = params_for(dragon, &request, as_of_ms);
        assert_eq!(params["date"], json!("2026-12-25"));
        let anomaly = capabilities::find("news/anomaly/analysis").unwrap();
        let mut request = req("news", Some("news/anomaly/analysis"));
        request.symbols.clear();
        let params = params_for(anomaly, &request, as_of_ms);
        assert_eq!(params["end_date"], json!("2026-12-25"));
        assert_eq!(params["begin_date"], json!("2026-12-20"));
        // as_of 恰好是 UTC 16:00:00（北京零点）时，as_of_date 仍是 UTC 日期。
        let boundary = parse_as_of("2026-12-25T16:00:00").unwrap();
        let params = params_for(anomaly, &request, boundary);
        assert_eq!(params["end_date"], json!("2026-12-25"));
    }

    #[test]
    fn split_symbols_auto_chunks_over_limit() {
        let batch = capabilities::find("a-share/prices/historical-batch").unwrap();
        let small: Vec<String> = (0..5).map(|i| format!("60000{i}.SH")).collect();
        assert_eq!(split_symbols(batch, &small).len(), 1);
        let big: Vec<String> = (0..23).map(|i| format!("6000{i:02}.SH")).collect();
        let chunks = split_symbols(batch, &big);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 10);
        assert_eq!(chunks[1].len(), 10);
        assert_eq!(chunks[2].len(), 3);
        let none = capabilities::find("a-share/special-data/limit-up-pool").unwrap();
        assert_eq!(split_symbols(none, &[]), vec![Vec::<String>::new()]);
    }

    #[test]
    fn validate_symbols_allows_batch_over_limit() {
        let batch = capabilities::find("a-share/prices/historical-batch").unwrap();
        let many: Vec<String> = (0..101).map(|i| format!("600{i:03}.SH")).collect();
        assert!(validate_symbols(batch, &many).is_ok());
        assert!(validate_symbols(batch, &[]).is_err());
    }

    #[test]
    fn concurrency_defaults_and_clamps() {
        let mut request = req("daily", None);
        assert_eq!(concurrency_of(&request), 8);
        request.params = Some(json!({"concurrency": 64}).as_object().cloned().unwrap());
        assert_eq!(concurrency_of(&request), 16);
        request.params = Some(json!({"concurrency": 0}).as_object().cloned().unwrap());
        assert_eq!(concurrency_of(&request), 1);
        request.params = None;
        request.config.params = Some(json!({"concurrency": 3}).as_object().cloned().unwrap());
        assert_eq!(concurrency_of(&request), 3);
    }

    #[test]
    fn validate_chunk_rejects_unrequested_symbol() {
        let cap = capabilities::find("a-share/prices/historical-batch").unwrap();
        let chunk = vec!["600519.SH".to_string()];
        let data = json!({"item": [
            {"thscode": "600519.SH", "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 1.0}]}
        ]});
        assert!(validate_chunk(cap, &chunk, &data).is_ok());
        let wrong = json!({"item": [
            {"thscode": "000001.SZ", "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 1.0}]}
        ]});
        assert!(matches!(
            validate_chunk(cap, &chunk, &wrong),
            Err(EngineError::ChunkMismatch(_))
        ));
    }

    #[test]
    fn fund_snapshot_accepts_batch_and_splits_at_100() {
        let cap = capabilities::find("fund/market/snapshot").unwrap();
        let two = vec!["510300.SH".to_string(), "161725.SZ".to_string()];
        assert!(validate_symbols(cap, &two).is_ok());
        assert_eq!(split_symbols(cap, &two).len(), 1);
        let many: Vec<String> = (0..150).map(|i| format!("510{i:03}.SH")).collect();
        let chunks = split_symbols(cap, &many);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 100);
        assert_eq!(chunks[1].len(), 50);
    }

    #[test]
    fn snapshot_batch_limits_follow_url_budget() {
        let a = capabilities::find("a-share/prices/snapshot").unwrap();
        assert_eq!(a.max_symbols, Some(500));
        let many: Vec<String> = (0..600).map(|i| format!("600{i:03}.SH")).collect();
        assert_eq!(split_symbols(a, &many).len(), 2);
        let idx = capabilities::find("a-share-index/prices/snapshot").unwrap();
        assert_eq!(idx.max_symbols, Some(500));
    }

    #[test]
    fn snapshot_symbols_optional_emits_thscodes() {
        let cap = capabilities::find("a-share/prices/snapshot").unwrap();
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let mut request = req("daily", Some("a-share/prices/snapshot"));
        request.symbols = vec!["600519.SH".to_string(), "000001.SZ".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["thscodes"], json!("600519.SH,000001.SZ"));
        let one = capabilities::find("a-share/prices/snapshot").unwrap();
        let mut single = req("daily", Some("a-share/prices/snapshot"));
        single.symbols = vec!["600519.SH".to_string()];
        let params = params_for(one, &single, as_of_ms);
        assert_eq!(params["thscodes"], json!("600519.SH"));
    }

    #[test]
    fn historical_batch_interval_defaults_and_overrides() {
        let cap = capabilities::find("a-share/prices/historical-batch").unwrap();
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let mut request = req("daily", Some("a-share/prices/historical-batch"));
        request.symbols = vec!["600519.SH".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["interval"], json!("1d"));
        request.params = Some(json!({"interval": "1w"}).as_object().cloned().unwrap());
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["interval"], json!("1w"));
    }

    #[test]
    fn dragon_tiger_institution_omits_range_days_by_default() {
        let cap =
            capabilities::find("a-share/special-data/dragon-tiger-stock-institution").unwrap();
        let as_of_ms = parse_as_of("2026-10-12T15:00:00").unwrap();
        let mut request = req(
            "special_data",
            Some("a-share/special-data/dragon-tiger-stock-institution"),
        );
        request.symbols = vec!["301052.SZ".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert!(
            !params.as_object().unwrap().contains_key("range_days"),
            "默认不应发送 range_days：{params}"
        );
        request.params = Some(json!({"range_days": 3}).as_object().cloned().unwrap());
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["range_days"], json!(3));
    }

    #[test]
    fn fund_quota_summary_default_tab_is_valid_enum() {
        let cap = capabilities::find("fund/quota/summary").unwrap();
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let request = req("fund", Some("fund/quota/summary"));
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["tab"], json!("[\"nazhi100\"]"));
        let list = capabilities::find("fund/quota/list").unwrap();
        let request = req("fund", Some("fund/quota/list"));
        let params = params_for(list, &request, as_of_ms);
        assert_eq!(params["tab"], json!("[\"remen\"]"));
    }

    #[test]
    fn kline_defaults_to_forward_adjust_and_labels_rows() {
        let cap = capabilities::find("a-share/prices/historical").unwrap();
        let as_of_ms = parse_as_of("2026-12-25T15:00:00").unwrap();
        let mut request = req("daily", Some("a-share/prices/historical"));
        request.symbols = vec!["600519.SH".to_string()];
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["adjust"], json!("forward"));
        let mut rows = vec![Row {
            symbol: "600519.SH".to_string(),
            value: 1.0,
            event_time: "2026-12-24T00:00:00".to_string(),
            fields: None,
            text_fields: None,
        }];
        inject_adjust_label(cap, &request, &mut rows);
        assert_eq!(
            rows[0].text_fields.as_ref().unwrap().get("adjust").unwrap(),
            "forward"
        );
        request.config.adjust = Some("none".to_string());
        let params = params_for(cap, &request, as_of_ms);
        assert_eq!(params["adjust"], json!("none"));
        inject_adjust_label(cap, &request, &mut rows);
        assert_eq!(
            rows[0].text_fields.as_ref().unwrap().get("adjust").unwrap(),
            "none"
        );
    }

    #[test]
    fn cross_sectional_event_time_is_utc_even_at_beijing_midnight() {
        let as_of_ms = parse_as_of("2026-12-25T16:00:00").unwrap();
        let cap = capabilities::find("a-share/special-data/hot-stock-list").unwrap();
        let data =
            json!({"item": [{"thscode": "002583.SZ", "name": "海能达", "rank": 1, "heat": "100"}]});
        let rows = rows_for(cap, &[], &data, as_of_ms).unwrap();
        assert_eq!(rows[0].event_time, "2026-12-25T16:00:00");
    }
}
