//! 常驻模式（boshu-plugin-rpc-v2）端到端：spawn 二进制，按行收发 `{id, action, payload}`。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};

fn http_ok(body: &serde_json::Value) -> String {
    let text = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        text.len(),
        text
    )
}

#[test]
fn resident_mode_boots_and_reads() {
    let body = http_ok(&serde_json::json!({
        "code": 0,
        "data": {"item": [{"date_ms": 1_796_832_000_000_i64, "close_price": 10.5}]},
    }));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mock = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0_u8; 4096];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(body.as_bytes());
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_bs-fuyao-engine"))
        .env("BS_FUYAO_TEST_KEY_RESIDENT", "test-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn 引擎");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));

    writeln!(stdin, "{}", serde_json::json!({"id": 1, "action": "boot"})).expect("写 boot");
    let mut line = String::new();
    reader.read_line(&mut line).expect("读 boot 响应");
    let boot: serde_json::Value = serde_json::from_str(&line).expect("boot JSON");
    assert_eq!(boot["id"], 1);
    assert_eq!(boot["result"], serde_json::json!({}));

    let payload = serde_json::json!({
        "action": "read",
        "domain": "daily",
        "capability": "a-share/prices/historical",
        "as_of": "2026-12-11T15:00:00",
        "symbols": ["600519.SH"],
        "config": {
            "base_url": format!("http://{addr}"),
            "api_key_env": "BS_FUYAO_TEST_KEY_RESIDENT",
            "min_interval_ms": 0,
            "backoff_ms": 1,
        },
    });
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"id": 2, "action": "read", "payload": payload})
    )
    .expect("写 read");
    line.clear();
    reader.read_line(&mut line).expect("读 read 响应");
    let read: serde_json::Value = serde_json::from_str(&line).expect("read JSON");
    assert_eq!(read["id"], 2);
    assert_eq!(read["result"]["rows"][0]["value"], 10.5);

    writeln!(stdin, "{}", serde_json::json!({"id": 3, "action": "nope"})).expect("写 nope");
    line.clear();
    reader.read_line(&mut line).expect("读 nope 响应");
    let nope: serde_json::Value = serde_json::from_str(&line).expect("nope JSON");
    assert_eq!(nope["error"]["code"], "fuyao.invalid_action");

    drop(stdin);
    let _ = child.wait();
    mock.join().expect("mock 线程");
}
