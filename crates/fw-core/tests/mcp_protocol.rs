//! Integration tests for MCP 2026-07-28 methods (discover, prompts, resources, templates,
//! PRO key forwarding, and streaming upload headers/lang) against a local mock HTTP server.

use fw_core::mcp::Mcp;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone, Default)]
struct Recorded {
    requests: Arc<Mutex<Vec<(String, String, Value)>>>,
}

async fn start_mock() -> (String, Recorded) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Recorded::default();
    let rec = recorded.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let rec = rec.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end + content_len
                    {
                        break;
                    }
                }
                let end = header_end.unwrap_or(buf.len());
                let head_str = String::from_utf8_lossy(&buf[..end]).to_string();
                let first_line = head_str.lines().next().unwrap_or("").to_string();
                let body_bytes = &buf[end..];

                if first_line.starts_with("PUT /api/upload/file") {
                    rec.requests.lock().unwrap().push((first_line, head_str, json!({ "bytes": body_bytes.len() })));
                    let resp_body = json!({
                        "url": format!("http://{addr}/a-b-c-d-123456789"),
                        "combo": "a-b-c-d-123456789",
                        "deleteUrl": format!("http://{addr}/d/{}", "a".repeat(128)),
                        "expiresAt": 1_800_000_000_000i64
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                let call: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
                let id = call.get("id").cloned().unwrap_or(json!(null));
                let method = call.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let params = call.get("params").cloned().unwrap_or(json!({}));
                rec.requests.lock().unwrap().push((method.clone(), head_str, call.clone()));

                let (extra_hdr, resp_body) = match method.as_str() {
                    "initialize" => (
                        "Mcp-Session-Id: test-sess\r\n",
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2026-07-28",
                                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                                "serverInfo": { "name": "FourWordsMock", "version": "1.6.0" }
                            }
                        })
                        .to_string(),
                    ),
                    "notifications/initialized" => {
                        let _ = socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    }
                    "server/discover" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "supportedVersions": ["2026-07-28"], "instructions": "Be concise." } })
                            .to_string(),
                    ),
                    "prompts/list" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "prompts": [{ "name": "fourwords_create_room", "title": "Create" }] } })
                            .to_string(),
                    ),
                    "prompts/get" => (
                        "",
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "description": "Create", "messages": [{ "role": "user", "content": { "type": "text", "text": "Hello prompt" } }] }
                        })
                        .to_string(),
                    ),
                    "resources/list" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "resources": [{ "uri": "skill://fourwords-collaboration/SKILL.md", "name": "skill" }] } }).to_string(),
                    ),
                    "resources/templates/list" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "resourceTemplates": [{ "uriTemplate": "fourwords://room/{room}/doc", "name": "doc" }] } }).to_string(),
                    ),
                    "resources/read" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "contents": [{ "uri": params["uri"], "mimeType": "text/markdown", "text": "# Skill" }] } }).to_string(),
                    ),
                    "tools/call" => (
                        "",
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "structuredContent": { "ok": true, "args": params["arguments"] } } })
                            .to_string(),
                    ),
                    _ => ("", json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } }).to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    extra_hdr,
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), recorded)
}

#[tokio::test]
async fn mcp_2026_surface_pro_key_and_stream_upload() {
    let (origin, recorded) = start_mock().await;
    let pro = "fwpn_0123456789abcdef0123456789abcdef";
    let notify = "fedcba9876543210fedcba9876543210";
    let mcp = Mcp::with_endpoint_and_keys(format!("{origin}/mcp").parse().unwrap(), Some(notify.into()), Some(pro.into())).unwrap();

    mcp.initialize().await.unwrap();
    let (info, caps, proto) = mcp.server_metadata().await;
    assert_eq!(proto, "2026-07-28");
    assert_eq!(info.unwrap()["name"], "FourWordsMock");
    assert!(caps.unwrap().get("prompts").is_some());

    let disc = mcp.discover().await.unwrap();
    assert_eq!(disc["instructions"], "Be concise.");
    assert_eq!(mcp.list_prompts().await.unwrap().len(), 1);
    let pr = mcp.get_prompt("fourwords_create_room", json!({"topic":"t"})).await.unwrap();
    assert_eq!(pr["messages"][0]["content"]["text"], "Hello prompt");
    assert_eq!(mcp.list_resources().await.unwrap().len(), 1);
    assert_eq!(mcp.list_resource_templates().await.unwrap().len(), 1);
    let res = mcp.read_resource("skill://fourwords-collaboration/SKILL.md").await.unwrap();
    assert_eq!(res["contents"][0]["text"], "# Skill");

    let called = mcp.call("upload_text", json!({"content":"hi"})).await.unwrap();
    assert_eq!(called["args"]["notify_key"], notify);
    assert_eq!(called["args"]["prokeynotify"], pro);

    let streamed =
        mcp.upload_file_stream("a.bin", reqwest::Body::from("abc"), Some(3), true, "application/octet-stream", Some("en")).await.unwrap();
    assert_eq!(streamed["combo"], "a-b-c-d-123456789");

    let reqs = recorded.requests.lock().unwrap();
    let (line, hdrs, _) = reqs.iter().find(|(m, _, _)| m.starts_with("PUT /api/upload/file")).unwrap();
    assert!(line.contains("lang=en"));
    assert!(line.contains(&format!("prokeynotify={pro}")));
    assert!(hdrs.to_ascii_lowercase().contains(&format!("x-pro-notify-key: {pro}")));
}
