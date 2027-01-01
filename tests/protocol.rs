//! 端到端协议测试：本地 mock HTTP 服务 + 真实 reqwest 调用，不联网、不碰生产 Key。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bs_fuyao_engine::handle;
use serde_json::{json, Value};

const AS_OF: &str = "2026-12-11T15:00:00";

/// 当前 UTC 时间（秒精度）：仅当日快照端点必须传今天，否则会被 PIT 防护拦成空行。
fn today_as_of() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .expect("ts")
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

struct Mock {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    handle: JoinHandle<()>,
}

impl Mock {
    fn start(bodies: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let handle = std::thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().expect("accept");
                let request = read_request(&mut stream);
                seen.lock().expect("lock").push(request);
                let _ = stream.write_all(body.as_bytes());
            }
        });
        Self {
            base_url: format!("http://{addr}"),
            requests,
            handle,
        }
    }

    fn count(&self) -> usize {
        self.requests.lock().expect("lock").len()
    }

    fn finish(self) {
        self.handle.join().expect("mock 线程");
    }
}

fn read_request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

fn http_ok(body: &Value) -> String {
    let text = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        text.len(),
        text
    )
}

fn http_status(code: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {code} ERROR\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

fn request(base_url: &str, env_name: &str, extra: Value) -> String {
    let mut payload = json!({
        "action": "read",
        "domain": "daily",
        "as_of": AS_OF,
        "symbols": ["600519.SH"],
        "config": {
            "base_url": base_url,
            "api_key_env": env_name,
            "min_interval_ms": 0,
            "backoff_ms": 1,
        },
    });
    if let Value::Object(extra) = extra {
        for (k, v) in extra {
            payload[k] = v;
        }
    }
    payload.to_string()
}

#[tokio::test]
async fn daily_success_filters_pit_and_maps_close() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DAILY", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "message": "ok",
        "request_id": "req-1",
        "data": {"item": [
            {"date_ms": 1_796_832_000_000_i64, "close_price": 10.5},
            {"date_ms": 1_797_004_800_000_i64, "close_price": 99.0},
        ]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_DAILY", json!({}));
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(value["rows"][0]["symbol"], "600519.SH");
    assert_eq!(value["rows"][0]["value"], 10.5);
    assert_eq!(value["rows"][0]["event_time"], "2026-12-10T00:00:00");
}

#[tokio::test]
async fn retryable_code_retries_then_succeeds() {
    std::env::set_var("BS_FUYAO_TEST_KEY_RETRY", "test-key");
    let first = http_ok(&json!({"code": 5002, "message": "upstream timeout", "data": null}));
    let second = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"date_ms": 1_796_972_400_000_i64, "close_price": 7.0}]},
    }));
    let mock = Mock::start(vec![first, second]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_RETRY", json!({}));
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["value"], 7.0);
}

#[tokio::test]
async fn non_retryable_code_fails_fast() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DENY", "test-key");
    let body = http_ok(&json!({"code": 2003, "message": "无权限", "data": null}));
    let mock = Mock::start(vec![body]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_DENY", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.upstream");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("2003"));
    assert_eq!(mock.count(), 1, "2003 不应重试");
    mock.finish();
}

#[tokio::test]
async fn http_429_retries_then_reports_rate_limit() {
    std::env::set_var("BS_FUYAO_TEST_KEY_429", "test-key");
    let bodies = vec![
        http_status(429, "slow down"),
        http_status(429, "slow down"),
        http_status(429, "slow down"),
    ];
    let mock = Mock::start(bodies);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_429", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert!(value["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("429"));
    assert_eq!(mock.count(), 3);
    mock.finish();
}

#[tokio::test]
async fn missing_api_key_is_a_stable_error() {
    let out = request("http://127.0.0.1:9", "BS_FUYAO_TEST_KEY_UNSET", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.missing_api_key");
}

#[tokio::test]
async fn unsupported_domain_is_explicit() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DOMAIN", "test-key");
    let out = request(
        "http://127.0.0.1:9",
        "BS_FUYAO_TEST_KEY_DOMAIN",
        json!({"domain": "weather"}),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.domain_unsupported");
}

#[tokio::test]
async fn symbol_count_is_enforced() {
    std::env::set_var("BS_FUYAO_TEST_KEY_SYMBOL", "test-key");
    let out = request(
        "http://127.0.0.1:9",
        "BS_FUYAO_TEST_KEY_SYMBOL",
        json!({"symbols": ["600519.SH", "000001.SZ"]}),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.symbol_count");
}

#[tokio::test]
async fn invalid_action_is_rejected() {
    std::env::set_var("BS_FUYAO_TEST_KEY_ACTION", "test-key");
    let out = request(
        "http://127.0.0.1:9",
        "BS_FUYAO_TEST_KEY_ACTION",
        json!({"action": "write"}),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.invalid_action");
}

#[tokio::test]
async fn snapshot_capability_returns_fields_at_as_of() {
    std::env::set_var("BS_FUYAO_TEST_KEY_SNAPSHOT", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [{
            "thscode": "600519.SH",
            "last_price": 1277.8,
            "open_price": 1252.08,
            "high_price": 1282,
            "volume": 3098875,
        }]},
    }));
    let mock = Mock::start(vec![body]);
    let today = today_as_of();
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_SNAPSHOT",
        json!({"capability": "a-share/prices/snapshot", "as_of": today}),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["value"], 1277.8);
    assert_eq!(value["rows"][0]["event_time"], today);
    assert_eq!(value["rows"][0]["fields"]["open_price"], 1252.08);
    assert_eq!(value["rows"][0]["fields"]["volume"], 3098875.0);
}

#[tokio::test]
async fn batch_capability_uses_group_symbols() {
    std::env::set_var("BS_FUYAO_TEST_KEY_BATCH", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [
            {"thscode": "600519.SH", "timestamp": 1, "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 10.5}]},
            {"thscode": "000001.SZ", "timestamp": 1, "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 7.0}]},
        ]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_BATCH",
        json!({
            "capability": "a-share/prices/historical-batch",
            "symbols": ["600519.SH", "000001.SZ"],
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row["symbol"] == "600519.SH" && row["value"] == 10.5));
    assert!(rows
        .iter()
        .any(|row| row["symbol"] == "000001.SZ" && row["value"] == 7.0));
}

#[tokio::test]
async fn cross_sectional_capability_uses_as_of() {
    std::env::set_var("BS_FUYAO_TEST_KEY_POOL", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"thscode": "600519.SH", "last_price": 1277.8, "open_times": 2}]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_POOL",
        json!({
            "domain": "special_data",
            "capability": "a-share/special-data/limit-up-pool",
            "symbols": [],
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["event_time"], AS_OF);
    assert_eq!(value["rows"][0]["symbol"], "600519.SH");
}

#[tokio::test]
async fn no_data_code_returns_empty_rows() {
    std::env::set_var("BS_FUYAO_TEST_KEY_EMPTY", "test-key");
    let body = http_ok(&json!({"code": 3002, "message": "数据未就绪", "data": null}));
    let mock = Mock::start(vec![body]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_EMPTY", json!({}));
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn news_anomaly_query_uses_hyphen_dates_and_maps_content() {
    std::env::set_var("BS_FUYAO_TEST_KEY_ANOMALY_NEWS", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"items": [{
            "analysis_id": "22017513",
            "domain": "FUTURES",
            "analysis_content": "AI算力需求预期",
            "key_word_list": ["AI算力需求预期"],
            "tag_code": "SHARP_RISE",
            "tag_name": "大涨",
            "link_url": "https://flow.10jqka.com.cn/app/anomaly_analysis/",
            "create_time": 1_796_832_000_000_i64,
            "last_anomaly_time": 1_796_831_000_000_i64,
            "first_publish_time": 1_796_832_000_000_i64,
            "tag_code_update_time": 1_796_832_000_000_i64,
        }]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_ANOMALY_NEWS",
        json!({
            "domain": "news",
            "capability": "news/anomaly/analysis",
            "symbols": [],
        }),
    );
    let (value, code) = handle(&out).await;
    let seen = mock.requests.lock().expect("lock")[0].clone();
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert!(seen.contains("begin_date=2026-12-06"), "{seen}");
    assert!(seen.contains("end_date=2026-12-11"), "{seen}");
    assert!(!seen.contains("thscode="), "{seen}");
    assert_eq!(value["rows"][0]["symbol"], "22017513");
    assert_eq!(value["rows"][0]["event_time"], "2026-12-10T00:00:00");
    assert_eq!(value["rows"][0]["text_fields"]["tag_name"], "大涨");
    assert!(value["rows"][0]["text_fields"]["analysis_content"]
        .as_str()
        .unwrap_or_default()
        .contains("AI算力"));
}

#[tokio::test]
async fn limit_up_ladder_omits_date_and_expands_boards() {
    std::env::set_var("BS_FUYAO_TEST_KEY_LADDER", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [
            {"date": "20261210", "boards": {
                "two_board": [
                    {"thscode": "603986.SH", "ticker": "603986", "name": "兆易创新", "board_num": 2, "seal_nextday": null, "sign_level": 1},
                ],
                "three_board": [],
                "four_board": [],
                "five_board": [],
                "six_board": [],
                "seven_over": [],
            }},
            {"date": "20261212", "boards": {
                "two_board": [{"thscode": "300750.SZ", "ticker": "300750", "name": "宁德时代", "board_num": 2, "sign_level": 1}],
            }},
        ]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_LADDER",
        json!({
            "domain": "special_data",
            "capability": "a-share/special-data/limit-up-ladder",
            "symbols": [],
        }),
    );
    let (value, code) = handle(&out).await;
    let seen = mock.requests.lock().expect("lock")[0].clone();
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert!(!seen.contains("date="), "{seen}");
    let rows = value["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["symbol"], "603986.SH");
    assert_eq!(rows[0]["value"], 2.0);
    assert_eq!(rows[0]["event_time"], "2026-12-10T00:00:00");
    assert_eq!(rows[0]["text_fields"]["name"], "兆易创新");
    assert_eq!(rows[0]["fields"]["sign_level"], 1.0);
}

#[tokio::test]
async fn news_topic_hot_list_maps_id_text_and_source_time() {
    std::env::set_var("BS_FUYAO_TEST_KEY_HOT_TOPIC", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"items": [{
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
            "source_created_at": "2026-12-10 10:43:34",
            "source_updated_at": "2026-12-10 10:45:09",
        }]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_HOT_TOPIC",
        json!({
            "domain": "news",
            "capability": "news/topic/hot-list",
            "symbols": [],
        }),
    );
    let (value, code) = handle(&out).await;
    let seen = mock.requests.lock().expect("lock")[0].clone();
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert!(seen.contains("limit=10"), "{seen}");
    let row = &value["rows"][0];
    assert_eq!(row["symbol"], "5093");
    assert_eq!(row["event_time"], "2026-12-10T02:43:34");
    assert_eq!(row["fields"]["important_flag"], 1.0);
    assert_eq!(row["fields"]["pinned_flag"], 1.0);
    assert_eq!(
        row["text_fields"]["title"],
        "MiniMax M4 发布：2.74万亿参数，显存压力转给SSD"
    );
    assert_eq!(
        row["text_fields"]["url"],
        "https://news.10jqka.com.cn/deep-topic/topic/dt_1"
    );
    assert_eq!(
        row["text_fields"]["propagation_chain"],
        "显存瓶颈->SSD扩容->存储链量升"
    );
    assert_eq!(row["text_fields"]["pin_label"], "架构升级！");
    assert_eq!(
        row["text_fields"]["source_updated_at"],
        "2026-12-10 10:45:09"
    );
}

#[tokio::test]
async fn meta_tickers_search_maps_rows() {
    std::env::set_var("BS_FUYAO_TEST_KEY_META", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [{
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
        }]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_META",
        json!({
            "domain": "meta",
            "capability": "meta/tickers/search",
            "symbols": [],
            "params": {"q": "平安", "limit": 2},
        }),
    );
    let (value, code) = handle(&out).await;
    let seen = mock.requests.lock().expect("lock")[0].clone();
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert!(seen.contains("q="), "{seen}");
    assert!(seen.contains("limit=2"), "{seen}");
    assert_eq!(value["rows"][0]["symbol"], "601318.SH");
    assert_eq!(value["rows"][0]["text_fields"]["name"], "中国平安");
    assert_eq!(value["rows"][0]["text_fields"]["list_date"], "2007-03-01");
}

#[tokio::test]
async fn nav_volatility_rows_map_rsi() {
    std::env::set_var("BS_FUYAO_TEST_KEY_NAVVOL", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"thscode": "510300.SH", "rsi": 0.6589}]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_NAVVOL",
        json!({
            "domain": "fund",
            "capability": "fund/performance/nav-volatility",
            "symbols": ["510300.SH"],
            "as_of": today_as_of(),
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["symbol"], "510300.SH");
    assert_eq!(value["rows"][0]["value"], 0.6589);
}

#[tokio::test]
async fn market_dump_download_url_returns_single_row() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DUMP", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {
            "presigned_url": "https://o.thsi.cn/x.parquet?sig=1",
            "presigned_url_expires_at": "2026-12-29T07:36:57+08:00",
            "expires_in_seconds": 300,
        },
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_DUMP",
        json!({
            "domain": "daily",
            "capability": "a-share/prices/dump-daily-k",
            "symbols": ["daily-k"],
            "as_of": today_as_of(),
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["symbol"], "daily-k");
    assert_eq!(value["rows"][0]["value"], 300.0);
    assert_eq!(
        value["rows"][0]["text_fields"]["presigned_url"],
        "https://o.thsi.cn/x.parquet?sig=1"
    );
}

#[tokio::test]
async fn historical_as_of_on_current_only_returns_empty_with_notice() {
    std::env::set_var("BS_FUYAO_TEST_KEY_CURRENT_ONLY", "test-key");
    let out = request(
        "http://127.0.0.1:9",
        "BS_FUYAO_TEST_KEY_CURRENT_ONLY",
        json!({
            "domain": "daily",
            "capability": "a-share/prices/snapshot",
            "symbols": ["600519.SH"],
            "as_of": "2026-12-11T15:00:00",
        }),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"].as_array().map(Vec::len), Some(0));
    let notice = value["notice"].as_str().expect("应带 notice 提示");
    assert!(notice.contains("a-share/prices/snapshot"), "{notice}");
    assert!(notice.contains("2026-12-11"), "{notice}");
}

#[tokio::test]
async fn dragon_tiger_list_emits_hot_money_second_group() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DTL", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {
            "board_type": "all",
            "trade_date": "2026-12-10",
            "stock_items": [{"thscode": "002407.SZ", "name": "多氟多", "net_value": 100.0}],
            "hot_money_items": [{
                "name": "温州帮",
                "buying": 50.0,
                "rows": [{"thscode": "002045.SZ"}],
            }],
        },
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_DTL",
        json!({
            "domain": "special_data",
            "capability": "a-share/special-data/dragon-tiger-list",
            "symbols": [],
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row["symbol"] == "002407.SZ" && row["value"] == 100.0));
    let hot = rows
        .iter()
        .find(|row| row["symbol"] == "温州帮")
        .expect("游资榜行");
    assert_eq!(hot["value"], 50.0);
    assert!(hot["text_fields"]["rows"]
        .as_str()
        .unwrap_or_default()
        .contains("002045.SZ"));
}

#[tokio::test]
async fn batch_over_chunk_limit_splits_and_merges() {
    std::env::set_var("BS_FUYAO_TEST_KEY_SPLIT", "test-key");
    let symbols: Vec<String> = (0..12).map(|i| format!("{i:06}.SZ")).collect();
    let body_for = |codes: &[String]| -> String {
        let groups: Vec<Value> = codes
            .iter()
            .map(|code| {
                json!({
                    "thscode": code,
                    "timestamp": 1,
                    "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 10.5}],
                })
            })
            .collect();
        http_ok(&json!({"code": 0, "data": {"item": groups}}))
    };
    let mock = Mock::start(vec![body_for(&symbols[..10]), body_for(&symbols[10..])]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_SPLIT",
        json!({
            "capability": "a-share/prices/historical-batch",
            "symbols": symbols,
            "params": {"concurrency": 1},
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 12);
    for symbol in &symbols {
        assert!(
            rows.iter().any(|row| row["symbol"] == *symbol),
            "缺标的 {symbol}"
        );
    }
}

#[tokio::test]
async fn chunk_mismatch_is_rejected() {
    std::env::set_var("BS_FUYAO_TEST_KEY_MISMATCH", "test-key");
    let body = http_ok(&json!({
        "code": 0,
        "data": {"item": [
            {"thscode": "000001.SZ", "timestamp": 1,
             "item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 1.0}]}
        ]},
    }));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_MISMATCH",
        json!({
            "capability": "a-share/prices/historical-batch",
            "symbols": ["600519.SH"],
        }),
    );
    let (value, code) = handle(&out).await;
    mock.finish();
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.chunk_mismatch");
}

#[tokio::test]
async fn daily_limited_429_is_not_retried() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DAILY_LIMIT", "test-key");
    let body = http_status(429, r#"{"code":4001,"message":"daily_limited"}"#);
    let mock = Mock::start(vec![body]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_DAILY_LIMIT", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.upstream");
    assert!(value["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("daily_limited"));
    assert_eq!(mock.count(), 1, "daily_limited 不应重试");
    mock.finish();
}

#[tokio::test]
async fn rate_limited_4001_retries_then_succeeds() {
    std::env::set_var("BS_FUYAO_TEST_KEY_RL4001", "test-key");
    let first = http_ok(&json!({"code": 4001, "message": "rate_limited", "data": null}));
    let second = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"date_ms": 1_796_972_400_000_i64, "close_price": 7.0}]},
    }));
    let mock = Mock::start(vec![first, second]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_RL4001", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(mock.count(), 2);
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["value"], 7.0);
}

#[tokio::test]
async fn http_502_retries_then_succeeds() {
    std::env::set_var("BS_FUYAO_TEST_KEY_502", "test-key");
    let first = http_status(502, "bad gateway");
    let second = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"date_ms": 1_796_972_400_000_i64, "close_price": 7.0}]},
    }));
    let mock = Mock::start(vec![first, second]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_502", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(mock.count(), 2);
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["value"], 7.0);
}

#[tokio::test]
async fn retry_after_header_is_honored_then_succeeds() {
    std::env::set_var("BS_FUYAO_TEST_KEY_RETRY_AFTER", "test-key");
    let first = format!(
        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        r#"{"code":4001,"message":"rate_limited"}"#.len(),
        r#"{"code":4001,"message":"rate_limited"}"#
    );
    let second = http_ok(&json!({
        "code": 0,
        "data": {"item": [{"date_ms": 1_796_972_400_000_i64, "close_price": 8.0}]},
    }));
    let mock = Mock::start(vec![first, second]);
    let out = request(&mock.base_url, "BS_FUYAO_TEST_KEY_RETRY_AFTER", json!({}));
    let (value, code) = handle(&out).await;
    assert_eq!(mock.count(), 2);
    mock.finish();
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["rows"][0]["value"], 8.0);
}

#[tokio::test]
async fn dump_not_ready_code_gets_friendly_message() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DUMP4040", "test-key");
    let body = http_ok(&json!({"code": 4040, "message": "dump not ready", "data": null}));
    let mock = Mock::start(vec![body]);
    let out = request(
        &mock.base_url,
        "BS_FUYAO_TEST_KEY_DUMP4040",
        json!({
            "domain": "daily",
            "capability": "a-share/prices/dump-daily-k-10d",
            "symbols": [],
            "as_of": today_as_of(),
        }),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    let message = value["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("dump 数据尚未就绪"), "{message}");
    mock.finish();
}
