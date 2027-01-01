//! compiled 泳道入口：一次性模式 stdin 读一个 JSON 请求、stdout 写一个 JSON 结果；
//! 常驻模式（boshu-plugin-rpc-v2）按行收发 `{id, action, payload}` / `{id, result|error}`。
//!
//! 常驻进程内 HTTP 连接池与限速闸进程级共享，跨请求复用 TLS 连接。

use std::io::{BufRead, BufWriter, Write};

use bs_fuyao_engine::{ABI, API_VERSION, COMPAT, PLUGIN_ID, VERSION};
use serde_json::{json, Value};

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn write_line(value: &Value) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    serde_json::to_writer(&mut out, value).map_err(std::io::Error::other)?;
    writeln!(out)?;
    out.flush()
}

#[tokio::main]
async fn main() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!("{PLUGIN_ID} {VERSION} (abi={ABI} api={API_VERSION} compat={COMPAT})");
        return;
    }
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("读取 stdin 失败：{e}");
                std::process::exit(2);
            }
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => one_shot(text).await,
        };
        match value.get("id").and_then(Value::as_u64) {
            Some(id) => resident_request(id, &value).await,
            None => one_shot(text).await,
        }
    }
}

/// 一次性模式：与旧行为一致，写一个结果后退出。
async fn one_shot(input: &str) -> ! {
    let (out, code) = bs_fuyao_engine::handle(input).await;
    println!("{out}");
    std::process::exit(code);
}

/// 常驻模式：一行一个请求，按 id 回 `{id, result}` 或 `{id, error}`。
async fn resident_request(id: u64, value: &Value) {
    let action = value.get("action").and_then(Value::as_str).unwrap_or("");
    match action {
        "boot" => {
            let _ = write_line(&json!({"id": id, "result": {}}));
        }
        "read" => {
            let payload = value
                .get("payload")
                .map(|p| p.to_string())
                .unwrap_or_default();
            let (out, code) = bs_fuyao_engine::handle(&payload).await;
            if code == 0 {
                let _ = write_line(&json!({"id": id, "result": out}));
            } else {
                let err = out
                    .get("error")
                    .cloned()
                    .unwrap_or_else(|| json!({"code": "fuyao.unknown", "message": "请求失败"}));
                let _ = write_line(&json!({"id": id, "error": err}));
            }
        }
        other => {
            let _ = write_line(&json!({
                "id": id,
                "error": {
                    "code": "fuyao.invalid_action",
                    "message": format!("常驻动作只支持 boot/read，收到 {other:?}")
                }
            }));
        }
    }
}
