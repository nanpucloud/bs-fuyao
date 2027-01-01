//! bs-fuyao 引擎库：`handle` 是 compiled 泳道的唯一入口（JSON 进、JSON 出）。

pub mod capabilities;
pub mod client;
pub mod domain;
pub mod dump;

use serde_json::{json, Value};

/// 插件身份与版本：单一真源是 `Cargo.toml`，清单与 CHANGELOG 由 `tests/version.rs` 对齐。
pub const PLUGIN_ID: &str = "bs-fuyao-source";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const ABI: &str = "compiled";
pub const API_VERSION: &str = "1";
pub const COMPAT: &str = ">=0.200";

/// 处理一次请求；返回 (stdout JSON, 退出码)。成功 `{"rows":[...]}`，失败 `{"error":{code,message}}`。
/// 仅当日快照在历史 as_of 下返回空行时附带 `notice` 提示。
pub async fn handle(input: &str) -> (Value, i32) {
    match domain::run(input).await {
        Ok(outcome) => {
            let mut payload = json!({"rows": outcome.rows});
            if let Some(notice) = outcome.notice {
                payload["notice"] = json!(notice);
            }
            (payload, 0)
        }
        Err(error) => (
            json!({"error": {"code": error.code(), "message": error.to_string()}}),
            1,
        ),
    }
}
