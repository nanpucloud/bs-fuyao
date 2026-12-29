//! 能力注册表的端到端约束：错误能力在发起 HTTP 之前就被拒。
//!
//! 用不可达地址 + 未设置 Key，确认拒绝发生在参数/密钥阶段之前，不产生网络请求。

use bs_fuyao_engine::handle;
use serde_json::{json, Value};

fn read(capability: Option<&str>) -> String {
    let mut payload = json!({
        "action": "read",
        "domain": "daily",
        "as_of": "2026-12-11T15:00:00",
        "symbols": ["600519.SH"],
        "config": {"base_url": "http://127.0.0.1:9", "api_key_env": "BS_FUYAO_TEST_KEY_CAPABILITY"},
    });
    if let Some(cap) = capability {
        payload["capability"] = json!(cap);
    }
    payload.to_string()
}

async fn expect_error(capability: Option<&str>, code: &str) {
    let (value, exit) = handle(&read(capability)).await;
    assert_eq!(exit, 1, "{value}");
    assert_eq!(value["error"]["code"], code, "{value}");
    assert!(value["rows"].is_null(), "失败不应返回 rows：{value}");
}

#[tokio::test]
async fn meta_search_reaches_key_check_not_pending() {
    let payload = json!({
        "action": "read",
        "domain": "meta",
        "capability": "meta/tickers/search",
        "as_of": "2026-12-11T15:00:00",
        "symbols": [],
        "config": {"base_url": "http://127.0.0.1:9", "api_key_env": "BS_FUYAO_TEST_KEY_CAPABILITY"},
    });
    let (value, exit) = handle(&payload.to_string()).await;
    assert_eq!(exit, 1, "{value}");
    assert_eq!(value["error"]["code"], "fuyao.missing_api_key", "{value}");
}

#[tokio::test]
async fn missing_required_param_is_rejected_before_http() {
    std::env::set_var("BS_FUYAO_TEST_KEY_REQ", "test-key");
    let payload = json!({
        "action": "read",
        "domain": "fundamental",
        "capability": "a-share/financials/indicators",
        "as_of": "2026-12-11T15:00:00",
        "symbols": ["300033.SZ"],
        "config": {"base_url": "http://127.0.0.1:9", "api_key_env": "BS_FUYAO_TEST_KEY_REQ"},
    });
    let (value, exit) = handle(&payload.to_string()).await;
    assert_eq!(exit, 1, "{value}");
    assert_eq!(value["error"]["code"], "fuyao.missing_param", "{value}");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("report"));
}

#[tokio::test]
async fn client_only_capability_is_rejected_before_http() {
    expect_error(
        Some("@a-share/capital-flow/snapshot"),
        "fuyao.capability_not_public",
    )
    .await;
}

#[tokio::test]
async fn unknown_capability_is_rejected() {
    expect_error(
        Some("a-share/not-a-real-endpoint"),
        "fuyao.capability_unknown",
    )
    .await;
}

#[tokio::test]
async fn capability_from_another_domain_is_rejected() {
    expect_error(
        Some("a-share/financials/indicators"),
        "fuyao.capability_domain_mismatch",
    )
    .await;
}

#[tokio::test]
async fn omitted_capability_keeps_domain_default() {
    // 不可达地址 + 未设置 Key：证明能力解析通过、走到了密钥检查。
    let (value, exit) = handle(&read(None)).await;
    assert_eq!(exit, 1);
    assert_eq!(value["error"]["code"], "fuyao.missing_api_key");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("BS_FUYAO_TEST_KEY_CAPABILITY"));
    let _: Value = value;
}
