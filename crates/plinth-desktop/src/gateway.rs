//! Mock of the unified local gateway (127.0.0.1:17870) so chat apps can be pointed at the app while it
//! runs on fixtures. The real gateway lives in `plinth-engines`; this one answers `/v1/models` and
//! `/v1/chat/completions` (JSON and SSE) with the canned reply of the running mock instance.

use crate::{
    mock::{mp, Mock},
    run::reply_text,
};
use plinth_core::msg::Code;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tauri::AppHandle;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub async fn serve(mock: Arc<Mock>, app: AppHandle) {
    let port = mock.inner.lock().unwrap().settings["gateway_port"].as_u64().unwrap_or(17870) as u16;
    let listener = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            let c = if e.kind() == std::io::ErrorKind::AddrInUse { mp(Code::GatewayPortTaken, &[("port", json!(port))]) } else { mp(Code::GatewayOpenFailed, &[("detail", json!(e.to_string()))]) };
            mock.inner.lock().unwrap().gateway_error = Some(c);
            mock.log(&app, "error", "gateway", format!("The gateway could not open port {port}: {e}"));
            return;
        }
    };
    mock.log(&app, "info", "gateway", format!("The demo gateway listens on 127.0.0.1:{port}"));
    loop {
        let Ok((sock, _)) = listener.accept().await else { continue };
        let m = mock.clone();
        let a = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = handle(sock, m, a).await;
        });
    }
}

async fn handle(mut s: TcpStream, mock: Arc<Mock>, app: AppHandle) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let (head_end, len) = loop {
        let n = s.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..p]).to_lowercase();
            let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
            break (p + 4, len);
        }
        if buf.len() > 1 << 20 {
            return Ok(());
        }
    };
    while buf.len() < head_end + len {
        let n = s.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let body: Value = serde_json::from_slice(&buf[head_end..(head_end + len).min(buf.len())]).unwrap_or(Value::Null);
    let cors = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\n";
    let inst = mock.inner.lock().unwrap().instance.clone();
    let running = inst.state == "running";
    let json_resp = |code: &str, v: Value| format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\n{cors}Connection: close\r\nContent-Length: {}\r\n\r\n{}", v.to_string().len(), v);
    match (method, path.split('?').next().unwrap_or("")) {
        ("OPTIONS", _) => s.write_all(format!("HTTP/1.1 204 No Content\r\n{cors}Connection: close\r\n\r\n").as_bytes()).await?,
        ("GET", "/v1/models") => {
            let data: Vec<Value> = if running { vec![json!({ "id": inst.name, "object": "model", "owned_by": "plinth" })] } else { vec![] };
            s.write_all(json_resp("200 OK", json!({ "object": "list", "data": data })).as_bytes()).await?
        }
        ("POST", "/v1/chat/completions") => {
            if !running {
                s.write_all(json_resp("503 Service Unavailable", json!({ "error": { "message": "No model is running. Start one in Plinth first.", "type": "no_instance" } })).as_bytes()).await?;
                return Ok(());
            }
            let prompt = body["messages"].as_array().and_then(|a| a.iter().rev().find(|m| m["role"] == "user")).and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
            let text = reply_text(&inst.name, &prompt);
            mock.log(&app, "info", "gateway", format!("POST /v1/chat/completions · {} · stream={}", inst.name, body["stream"] == json!(true)));
            mock.inner.lock().unwrap().requests += 1;
            if body["stream"] == json!(true) {
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n{cors}Connection: close\r\n\r\n").as_bytes()).await?;
                let chars: Vec<char> = text.chars().collect();
                for c in chars.chunks(3) {
                    let d: String = c.iter().collect();
                    let ev = json!({ "id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": inst.name, "choices": [{ "index": 0, "delta": { "content": d }, "finish_reason": null }] });
                    s.write_all(format!("data: {ev}\n\n").as_bytes()).await?;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                let end = json!({ "id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": inst.name, "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] });
                s.write_all(format!("data: {end}\n\ndata: [DONE]\n\n").as_bytes()).await?;
            } else {
                let v = json!({ "id": "chatcmpl-mock", "object": "chat.completion", "model": inst.name, "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 12, "completion_tokens": 60, "total_tokens": 72 } });
                s.write_all(json_resp("200 OK", v).as_bytes()).await?;
            }
        }
        _ => s.write_all(json_resp("404 Not Found", json!({ "error": { "message": "Not found in the Plinth mock gateway." } })).as_bytes()).await?,
    }
    s.shutdown().await
}
