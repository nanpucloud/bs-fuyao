//! dump 下载解析端到端：本地 mock 返回下载链接，另一个本地 mock 提供 Parquet 字节。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use arrow_array::{ArrayRef, Float64Array, Int64Array, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use bs_fuyao_engine::handle;
use chrono::{Duration as ChronoDuration, FixedOffset, TimeZone, Utc};
use parquet::arrow::ArrowWriter;
use serde_json::{json, Value};

fn shanghai() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("+08:00")
}

/// 上海自然日（相对今天偏移）的零点毫秒戳（上游 date_ms 口径）。
fn shanghai_midnight_ms(days_from_today: i64) -> i64 {
    let today = Utc::now().with_timezone(&shanghai()).date_naive();
    let date = today + ChronoDuration::days(days_from_today);
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight");
    shanghai()
        .from_local_datetime(&naive)
        .single()
        .expect("local")
        .timestamp_millis()
}

/// 上海自然日（相对今天偏移）的 event_time 期望值（`format_ms` 口径：上海零点 → `YYYY-MM-DDT00:00:00`）。
fn shanghai_event_time(days_from_today: i64) -> String {
    let today = Utc::now().with_timezone(&shanghai()).date_naive();
    (today + ChronoDuration::days(days_from_today))
        .format("%Y-%m-%dT00:00:00")
        .to_string()
}

fn today_as_of() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

struct MockServer {
    base: String,
    handle: JoinHandle<()>,
}

impl MockServer {
    fn start(response: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0_u8; 4096];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(&response);
                        return;
                    }
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        });
        Self {
            base: format!("http://{addr}"),
            handle,
        }
    }

    fn finish(self) {
        self.handle.join().expect("mock 线程");
    }
}

fn http_json(body: &Value) -> Vec<u8> {
    let text = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        text.len(),
        text
    )
    .into_bytes()
}

fn http_binary(bytes: Vec<u8>) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .into_bytes();
    out.extend_from_slice(&bytes);
    out
}

fn write_parquet(schema: Arc<Schema>, columns: Vec<ArrayRef>) -> Vec<u8> {
    let batch = RecordBatch::try_new(schema.clone(), columns).expect("batch");
    let mut buf = Vec::new();
    let mut writer = ArrowWriter::try_new(&mut buf, schema, None).expect("writer");
    writer.write(&batch).expect("write");
    writer.close().expect("close");
    buf
}

/// 4 行：两天（今天-2、今天-1）× 两只。
fn daily_k_parquet() -> Vec<u8> {
    let d1 = shanghai_midnight_ms(-2);
    let d2 = shanghai_midnight_ms(-1);
    let schema = Arc::new(Schema::new(vec![
        Field::new("thscode", DataType::Utf8, false),
        Field::new("currency", DataType::Utf8, true),
        Field::new("interval", DataType::Utf8, true),
        Field::new("adjusted", DataType::Utf8, true),
        Field::new("date_ms", DataType::Int64, false),
        Field::new("open_price", DataType::Float64, false),
        Field::new("high_price", DataType::Float64, false),
        Field::new("low_price", DataType::Float64, false),
        Field::new("close_price", DataType::Float64, false),
        Field::new("volume", DataType::Float64, false),
        Field::new("turnover", DataType::Float64, false),
    ]));
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(vec![
            "600519.SH",
            "000001.SZ",
            "600519.SH",
            "000001.SZ",
        ])),
        Arc::new(StringArray::from(vec!["CNY"; 4])),
        Arc::new(StringArray::from(vec!["1d"; 4])),
        Arc::new(StringArray::from(vec!["none"; 4])),
        Arc::new(Int64Array::from(vec![d1, d1, d2, d2])),
        Arc::new(Float64Array::from(vec![10.0, 20.0, 11.0, 21.0])),
        Arc::new(Float64Array::from(vec![10.5, 20.5, 11.5, 21.5])),
        Arc::new(Float64Array::from(vec![9.5, 19.5, 10.5, 20.5])),
        Arc::new(Float64Array::from(vec![10.2, 20.2, 11.2, 21.2])),
        Arc::new(Float64Array::from(vec![100.0, 200.0, 110.0, 210.0])),
        Arc::new(Float64Array::from(vec![1000.0, 2000.0, 1100.0, 2100.0])),
    ];
    write_parquet(schema, columns)
}

/// 2 行复权因子：昨天（-1）与明天（+1，用于 PIT 过滤）。
fn adjustment_parquet() -> Vec<u8> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("thscode", DataType::Utf8, false),
        Field::new("ticker", DataType::Utf8, true),
        Field::new("ex_date_ms", DataType::Int64, false),
        Field::new("dividend_per_share", DataType::Float64, false),
        Field::new("per_share_bonus", DataType::Float64, false),
        Field::new("allotment_ratio", DataType::Float64, false),
        Field::new("allotment_price", DataType::Float64, false),
        Field::new("currency", DataType::Utf8, true),
    ]));
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(vec!["600519.SH", "000001.SZ"])),
        Arc::new(StringArray::from(vec!["600519", "000001"])),
        Arc::new(Int64Array::from(vec![
            shanghai_midnight_ms(-1),
            shanghai_midnight_ms(1),
        ])),
        Arc::new(Float64Array::from(vec![0.3, 0.2])),
        Arc::new(Float64Array::from(vec![0.4, 0.5])),
        Arc::new(Float64Array::from(vec![0.0, 0.1])),
        Arc::new(Float64Array::from(vec![0.0, 5.0])),
        Arc::new(StringArray::from(vec!["CNY", "CNY"])),
    ];
    write_parquet(schema, columns)
}

fn dump_request(api_base: &str, capability: &str, extra: Value) -> String {
    let mut payload = json!({
        "action": "read",
        "domain": if capability.contains("adjustment") { "corporate_action" } else { "daily" },
        "capability": capability,
        "as_of": today_as_of(),
        "symbols": [],
        "config": {
            "base_url": api_base,
            "api_key_env": "BS_FUYAO_TEST_KEY_DUMP",
            "min_interval_ms": 0,
            "backoff_ms": 1,
        },
    });
    if let Value::Object(map) = extra {
        for (key, value) in map {
            payload[key] = value;
        }
    }
    payload.to_string()
}

#[tokio::test]
async fn daily_k_10d_download_filters_symbols() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DUMP", "test-key");
    let file = MockServer::start(http_binary(daily_k_parquet()));
    let api = MockServer::start(http_json(&json!({
        "code": 0,
        "data": {
            "presigned_url": format!("{}/dump.parquet", file.base),
            "presigned_url_expires_at": "2026-12-31T12:05:00+08:00",
            "expires_in_seconds": 300,
        },
    })));
    let out = dump_request(
        &api.base,
        "a-share/prices/dump-daily-k-10d",
        json!({"symbols": ["600519.SH"], "params": {"download": true}}),
    );
    let (value, code) = handle(&out).await;
    api.finish();
    file.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["symbol"] == "600519.SH"));
    assert_eq!(rows[0]["event_time"], shanghai_event_time(-2));
    assert_eq!(rows[1]["event_time"], shanghai_event_time(-1));
    assert_eq!(rows[0]["value"], 10.2);
    assert_eq!(rows[0]["fields"]["volume"], 100.0);
}

#[tokio::test]
async fn daily_k_10d_download_pages_rows() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DUMP", "test-key");
    let file = MockServer::start(http_binary(daily_k_parquet()));
    let api = MockServer::start(http_json(&json!({
        "code": 0,
        "data": {"presigned_url": format!("{}/dump.parquet", file.base), "expires_in_seconds": 300},
    })));
    let out = dump_request(
        &api.base,
        "a-share/prices/dump-daily-k-10d",
        json!({"params": {"download": true, "limit": 2, "offset": 1}}),
    );
    let (value, code) = handle(&out).await;
    api.finish();
    file.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    // 排序 (event_time, symbol)：[000001.SZ@d1, 600519.SH@d1, 000001.SZ@d2, 600519.SH@d2]。
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["symbol"], "600519.SH");
    assert_eq!(rows[0]["event_time"], shanghai_event_time(-2));
    assert_eq!(rows[1]["symbol"], "000001.SZ");
    assert_eq!(rows[1]["event_time"], shanghai_event_time(-1));
}

#[tokio::test]
async fn adjustment_factors_download_applies_pit() {
    std::env::set_var("BS_FUYAO_TEST_KEY_DUMP", "test-key");
    let file = MockServer::start(http_binary(adjustment_parquet()));
    let api = MockServer::start(http_json(&json!({
        "code": 0,
        "data": {"presigned_url": format!("{}/af.parquet", file.base), "expires_in_seconds": 300},
    })));
    let out = dump_request(
        &api.base,
        "a-share/corporate-actions/dump-adjustment-factors",
        json!({"params": {"download": true}}),
    );
    let (value, code) = handle(&out).await;
    api.finish();
    file.finish();
    assert_eq!(code, 0, "{value}");
    let rows = value["rows"].as_array().expect("rows");
    // 明天那条被 PIT 过滤（event_time > as_of）。
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["symbol"], "600519.SH");
    assert_eq!(rows[0]["value"], 0.3);
    assert_eq!(rows[0]["fields"]["per_share_bonus"], 0.4);
    assert_eq!(rows[0]["text_fields"]["ticker"], "600519");
    assert_eq!(rows[0]["event_time"], shanghai_event_time(-1));
}

#[tokio::test]
async fn daily_k_10y_download_is_rejected() {
    let out = dump_request(
        "http://127.0.0.1:9",
        "a-share/prices/dump-daily-k",
        json!({"params": {"download": true}}),
    );
    let (value, code) = handle(&out).await;
    assert_eq!(code, 1);
    assert_eq!(value["error"]["code"], "fuyao.dump_too_large");
}
