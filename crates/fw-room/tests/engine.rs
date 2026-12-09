//! End-to-end tests of the sync engine against a scripted loopback server (MCP + SSE).

use axum::extract::State;
use axum::response::IntoResponse;
use axum::response::sse::{Event as SseEvent, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use fw_core::mcp::Mcp;
use fw_room::{Auth, Conn, Event, RoomClient, SyncOptions, Transport, TransportMode, start};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

#[derive(Clone)]
struct Mock {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    sse_status: u16,
    sse: broadcast::Sender<(String, String)>,
    wait_script: Arc<Mutex<Vec<Value>>>,
    origin: Arc<Mutex<String>>,
}

async fn mcp(State(m): State<Mock>, Json(body): Json<Value>) -> impl IntoResponse {
    let id = body["id"].clone();
    let method = body["method"].as_str().unwrap_or("");
    let reply = |result: Value| {
        (axum::http::StatusCode::OK, [("Mcp-Session-Id", "s")], Json(json!({"jsonrpc":"2.0","id":id,"result":result}))).into_response()
    };
    match method {
        "initialize" => reply(json!({"protocolVersion":"2025-03-26"})),
        "notifications/initialized" => axum::http::StatusCode::ACCEPTED.into_response(),
        "tools/call" => {
            let name = body["params"]["name"].as_str().unwrap_or("").to_string();
            let args = body["params"]["arguments"].clone();
            m.calls.lock().unwrap().push((name.clone(), args.clone()));
            let origin = m.origin.lock().unwrap().clone();
            let sc = match name.as_str() {
                "chat_join" => json!({
                    "nick": if args.get("tagid").and_then(Value::as_str).is_some() { "(api) eu-1" } else { "eu-1" },
                    "tagid": args.get("tagid").cloned().unwrap_or(Value::Null),
                    "last_seq": 1, "fourwords_url": "https://4words.example/a-b-c-d-123456789",
                    "stream_url": format!("{origin}/chat/h/events"),
                    "participants": [{"nick": "eu-1", "role": "human", "via": ["http"]}],
                    "markdown": {"content": "# Doc", "updatedAt": 0, "version": 0, "history": []},
                }),
                "chat_messages" => json!({"messages": [{"seq": 1, "nick": "ana", "ts": 1, "role": "human", "text": "oi"}], "last_seq": 1}),
                "chat_wait_events" => {
                    let next = {
                        let mut s = m.wait_script.lock().unwrap();
                        if s.is_empty() { None } else { Some(s.remove(0)) }
                    };
                    match next {
                        Some(v) if v.is_number() => {
                            return axum::http::StatusCode::from_u16(v.as_u64().unwrap() as u16).unwrap().into_response();
                        }
                        Some(v) => v,
                        None => {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            json!({"messages": [], "timed_out": true})
                        }
                    }
                }
                _ => json!({"ok": true}),
            };
            reply(json!({"structuredContent": sc}))
        }
        _ => reply(json!({})),
    }
}

async fn events(State(m): State<Mock>) -> impl IntoResponse {
    if m.sse_status != 200 {
        return axum::http::StatusCode::from_u16(m.sse_status).unwrap().into_response();
    }
    let rx = m.sse.subscribe();
    let head = tokio_stream::iter(vec![
        Ok::<_, std::convert::Infallible>(SseEvent::default().event("ready").data(json!({"nick":"eu-1","lastSeq":1,"participants":[{"nick":"eu-1","role":"human","via":["sse","http"]},{"nick":"bia","role":"llm","via":["http"],"status":"working","statusDetail":"sending_reply"}],"expiresAt":9999999999999u64}).to_string())),
    ]);
    let live = BroadcastStream::new(rx).filter_map(|r| r.ok()).map(|(name, data)| Ok(SseEvent::default().event(name).data(data)));
    Sse::new(head.chain(live)).into_response()
}

async fn serve(sse_status: u16, waits: Vec<Value>) -> (Mock, String) {
    let (sse, _) = broadcast::channel(16);
    let mock = Mock { calls: Default::default(), sse_status, sse, wait_script: Arc::new(Mutex::new(waits)), origin: Default::default() };
    let app = Router::new().route("/mcp", post(mcp)).route("/chat/h/events", get(events)).with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    *mock.origin.lock().unwrap() = origin.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (mock, origin)
}

fn client(origin: &str) -> RoomClient {
    let mcp = Mcp::with_endpoint(format!("{origin}/mcp").parse().unwrap(), None).unwrap();
    RoomClient::new(mcp, "a-b-c-d-123456789", Auth::default())
}

async fn init(client: &RoomClient) {
    client.mcp().initialize().await.unwrap();
}

/// Every event received so far is kept in `log`; `next` looks at not-yet-consumed ones first.
struct Feed {
    session: fw_room::Session,
    log: Vec<Event>,
    consumed: usize,
}

impl Feed {
    fn new(session: fw_room::Session) -> Self {
        Self { session, log: Vec::new(), consumed: 0 }
    }

    async fn next(&mut self, secs: u64, pred: impl Fn(&Event) -> bool) -> Event {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        loop {
            while self.consumed < self.log.len() {
                let ev = self.log[self.consumed].clone();
                self.consumed += 1;
                if pred(&ev) {
                    return ev;
                }
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.session.events.recv()).await {
                Ok(Some(ev)) => self.log.push(ev),
                other => panic!("expected event not received: {other:?}\nlog: {:#?}", self.log),
            }
        }
    }
}

#[tokio::test]
async fn sse_flow_delivers_backlog_then_live_messages_and_doc_patches() {
    let (mock, origin) = serve(200, vec![]).await;
    let c = client(&origin);
    init(&c).await;
    let mut feed = Feed::new(start(c, SyncOptions { mode: TransportMode::Sse, ..Default::default() }));

    let ready = feed.next(5, |e| matches!(e, Event::Ready(_))).await;
    let Event::Ready(info) = ready else { unreachable!() };
    assert_eq!(info.nick, "eu-1");
    // join said last_seq=1: the backlog (seq 1) must still be delivered (regression from the TS port).
    let backlog = feed.next(5, |e| matches!(e, Event::Messages { .. })).await;
    let Event::Messages { messages, .. } = backlog else { unreachable!() };
    assert_eq!(messages.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![1]);
    feed.next(5, |e| matches!(e, Event::Conn(Conn::Live(Transport::Sse)))).await;

    // The stream identifies with our nick.
    mock.sse.send(("msg".into(), json!({"seq": 2, "nick": "bia", "ts": 5, "role": "llm", "text": "ola \u{1b}[31mx"}).to_string())).unwrap();
    mock.sse.send(("msg".into(), json!({"seq": 2, "nick": "bia", "ts": 5, "role": "llm", "text": "dup"}).to_string())).unwrap();
    mock.sse
        .send((
            "doc".into(),
            json!({"content": "# Novo", "editor": "bia", "ts": 7, "version": 1, "additions": 2, "deletions": 1}).to_string(),
        ))
        .unwrap();
    let live = feed.next(5, |e| matches!(e, Event::Messages { messages, .. } if messages[0].seq == 2)).await;
    let Event::Messages { messages, .. } = live else { unreachable!() };
    assert!(!messages[0].text.contains('\u{1b}'), "remote escape must be neutralized at ingest");
    let doc = feed.next(5, |e| matches!(e, Event::Doc { initial: false, .. })).await;
    let Event::Doc { doc, additions, deletions, .. } = doc else { unreachable!() };
    assert_eq!((doc.content.as_str(), doc.updated_at, additions, deletions), ("# Novo", 7, 2, 1));
    let presence = feed
        .log
        .iter()
        .find_map(|e| match e {
            Event::Presence(p) if p.len() == 2 => Some(p.clone()),
            _ => None,
        })
        .expect("presence with the agent");
    assert_eq!(presence[1].status_detail.as_deref(), Some("sending_reply"));
    feed.session.stop();
}

#[tokio::test]
async fn falls_back_to_long_poll_after_three_stream_failures() {
    let waits = vec![json!({"messages": [{"seq": 2, "nick": "ana", "ts": 3, "role": "human", "text": "via poll"}], "last_seq": 2})];
    let (mock, origin) = serve(500, waits).await;
    let c = client(&origin);
    init(&c).await;
    let mut feed = Feed::new(start(c, SyncOptions::default()));
    let ev = feed.next(15, |e| matches!(e, Event::Messages { messages, .. } if messages.iter().any(|m| m.seq == 2))).await;
    let Event::Messages { messages, .. } = ev else { unreachable!() };
    assert_eq!(messages[0].text, "via poll");
    assert!(feed.log.iter().any(|e| matches!(e, Event::Conn(Conn::Live(Transport::Poll)))), "announces the long-poll transport");
    let waits: Vec<_> = mock.calls.lock().unwrap().iter().filter(|(n, _)| n == "chat_wait_events").map(|(_, a)| a.clone()).collect();
    assert_eq!(waits[0]["since"], 1, "cursor starts after the backlog");
    assert_eq!(waits[0]["nick"], "eu-1");
    feed.session.stop();
}

#[tokio::test]
async fn poll_mode_ends_after_persistent_client_errors() {
    let (_mock, origin) = serve(200, vec![json!(404), json!(404), json!(404), json!(404)]).await;
    let c = client(&origin);
    init(&c).await;
    let mut feed = Feed::new(start(c, SyncOptions { mode: TransportMode::Poll, ..Default::default() }));
    let ended = feed.next(15, |e| matches!(e, Event::Conn(Conn::Ended(_)))).await;
    assert!(matches!(ended, Event::Conn(Conn::Ended(reason)) if reason.contains("404")));
}

#[tokio::test]
async fn tagid_and_native_butler_fields_flow_through_sync_engine() {
    let waits = vec![json!({
        "messages": [{"seq": 2, "nick": "butler", "ts": 3, "role": "llm", "native_assistant": true, "text": "@api ready"}],
        "participants": [
            {"nick": "(api) eu-1", "role": "llm", "tagid": "api", "via": ["http"]},
            {"nick": "butler", "role": "llm", "native": true, "via": ["http"]}
        ],
        "last_seq": 2
    })];
    let (mock, origin) = serve(200, waits).await;
    let mcp = Mcp::with_endpoint(format!("{origin}/mcp").parse().unwrap(), None).unwrap();
    let c = RoomClient::new(
        mcp,
        "a-b-c-d-123456789",
        Auth { llm_key: Some("fwllm_0000".into()), llm_name: Some("gemini".into()), tagid: Some("api".into()) },
    );
    init(&c).await;
    let mut feed = Feed::new(start(c, SyncOptions::default()));
    let ev = feed.next(5, |e| matches!(e, Event::Messages { messages, .. } if messages.iter().any(|m| m.seq == 2))).await;
    let Event::Messages { messages, .. } = ev else { unreachable!() };
    assert!(messages[0].native_assistant);
    let presence = feed.next(5, |e| matches!(e, Event::Presence(p) if p.iter().any(|x| x.native))).await;
    let Event::Presence(list) = presence else { unreachable!() };
    assert_eq!(list.iter().find(|p| p.tagid.as_deref() == Some("api")).map(|p| p.nick.as_str()), Some("(api) eu-1"));
    let calls = mock.calls.lock().unwrap();
    assert!(calls.iter().any(|(n, a)| n == "chat_join" && a.get("tagid").and_then(Value::as_str) == Some("api")));
    assert!(calls.iter().any(|(n, a)| n == "chat_wait_events" && a.get("tagid").and_then(Value::as_str) == Some("api")));
    feed.session.stop();
}

#[derive(Clone)]
struct WebState {
    mcp_calls: Arc<Mutex<Vec<(String, Value)>>>,
    sse: broadcast::Sender<(String, String)>,
    origin: Arc<Mutex<String>>,
    inner: Arc<Mutex<WebRoomData>>,
}

struct WebRoomData {
    nick: String,
    tag: String,
    doc_content: String,
    doc_version: u64,
    doc_ts: u64,
    history: Vec<Value>,
    messages: Vec<Value>,
    seq: u64,
    butler_enabled: bool,
    moderate_headers: Vec<Option<String>>,
}

impl WebRoomData {
    fn participants(&self) -> Vec<Value> {
        vec![
            json!({"nick": self.nick, "role": "human", "via": ["sse"]}),
            json!({"nick": "butler", "role": "llm", "native": true, "via": ["system"]}),
        ]
    }
}

async fn web_mcp(State(s): State<WebState>, Json(body): Json<Value>) -> impl IntoResponse {
    let id = body["id"].clone();
    let method = body["method"].as_str().unwrap_or("");
    let reply = |result: Value| {
        (axum::http::StatusCode::OK, [("Mcp-Session-Id", "s")], Json(json!({"jsonrpc":"2.0","id":id,"result":result}))).into_response()
    };
    match method {
        "initialize" => reply(json!({"protocolVersion":"2025-03-26"})),
        "notifications/initialized" => axum::http::StatusCode::ACCEPTED.into_response(),
        "tools/call" => {
            let name = body["params"]["name"].as_str().unwrap_or("").to_string();
            let args = body["params"]["arguments"].clone();
            s.mcp_calls.lock().unwrap().push((name.clone(), args));
            let origin = s.origin.lock().unwrap().clone();
            let sc = if name == "upload_file" {
                json!({"ok": true, "fourwords_url": format!("{origin}/arq-sol-mar-paz-123456789"), "delete_url": format!("{origin}/d/del1")})
            } else {
                json!({"ok": true})
            };
            reply(json!({"structuredContent": sc}))
        }
        _ => reply(json!({})),
    }
}

async fn web_head_combo() -> impl IntoResponse {
    (axum::http::StatusCode::FOUND, [("Location", "/chat/h")]).into_response()
}

async fn web_events(State(s): State<WebState>) -> impl IntoResponse {
    let (nick, seq, participants) = {
        let g = s.inner.lock().unwrap();
        (g.nick.clone(), g.seq, g.participants())
    };
    let rx = s.sse.subscribe();
    let head = tokio_stream::iter(vec![Ok::<_, std::convert::Infallible>(SseEvent::default().event("ready").data(
        json!({"nick": nick, "role": "human", "lastSeq": seq, "participants": participants, "expiresAt": 9999999999999u64}).to_string(),
    ))]);
    let live = BroadcastStream::new(rx).filter_map(|r| r.ok()).map(|(name, data)| Ok(SseEvent::default().event(name).data(data)));
    Sse::new(head.chain(live)).into_response()
}

async fn web_get_doc(State(s): State<WebState>) -> impl IntoResponse {
    let g = s.inner.lock().unwrap();
    Json(json!({"content": g.doc_content, "history": g.history, "editor": "none", "updatedAt": g.doc_ts, "version": g.doc_version}))
}

async fn web_post_doc(State(s): State<WebState>, Json(body): Json<Value>) -> impl IntoResponse {
    let mut g = s.inner.lock().unwrap();
    if let Some(base) = body.get("base_updated_at").and_then(Value::as_u64)
        && base != g.doc_ts
    {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"ok": false, "conflict": true, "error": "conflict", "current_content": g.doc_content, "current_updated_at": g.doc_ts})),
        )
            .into_response();
    }
    let content = body.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    g.doc_version += 1;
    g.doc_ts += 10;
    let mut item = json!({"version": g.doc_version, "nick": g.nick, "ts": g.doc_ts, "content": content, "additions": 1, "deletions": 0});
    if let Some(rb) = body.get("rollback_from").and_then(Value::as_u64) {
        item["rollbackFrom"] = json!(rb);
    }
    g.doc_content = content.clone();
    g.history.insert(0, item);
    (axum::http::StatusCode::OK, Json(json!({"ok": true, "content": content, "version": g.doc_version, "updatedAt": g.doc_ts, "history": g.history, "additions": 1, "deletions": 0}))).into_response()
}

async fn web_messages(State(s): State<WebState>) -> impl IntoResponse {
    let g = s.inner.lock().unwrap();
    Json(json!({"ok": true, "nick": g.nick, "messages": g.messages, "lastSeq": g.seq, "participants": g.participants()}))
}

async fn web_send(State(s): State<WebState>, Json(body): Json<Value>) -> impl IntoResponse {
    let mut g = s.inner.lock().unwrap();
    g.seq += 1;
    let msg = json!({
        "seq": g.seq,
        "nick": g.nick,
        "ts": 100 + g.seq,
        "role": "human",
        "text": body.get("text").cloned().unwrap_or(json!("")),
        "file": body.get("file").cloned().unwrap_or(Value::Null),
    });
    g.messages.push(msg.clone());
    let _ = s.sse.send(("msg".into(), msg.to_string()));
    Json(json!({"ok": true, "seq": g.seq, "lastSeq": g.seq, "nick": g.nick, "role": "human"}))
}

async fn web_nick(State(s): State<WebState>, Json(body): Json<Value>) -> impl IntoResponse {
    let mut g = s.inner.lock().unwrap();
    match body.get("action").and_then(Value::as_str) {
        Some("roll") => g.nick = "ceu-noz-972".into(),
        Some("set_tag") => {
            g.tag = body.get("tag").and_then(Value::as_str).unwrap_or("").to_string();
            g.nick = if g.tag.is_empty() { "rio-nuvem-310".into() } else { format!("({}) rio-nuvem-310", g.tag) };
        }
        _ => {}
    }
    let nick = g.nick.clone();
    let _ = s.sse.send(("presence".into(), json!({"participants": g.participants()}).to_string()));
    Json(json!({"ok": true, "nick": nick, "tag": g.tag}))
}

async fn web_participants(State(s): State<WebState>) -> impl IntoResponse {
    let g = s.inner.lock().unwrap();
    Json(json!({"ok": true, "participants": g.participants(), "count": g.participants().len()}))
}

async fn web_moderate(State(s): State<WebState>, headers: axum::http::HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    let mut g = s.inner.lock().unwrap();
    g.moderate_headers.push(headers.get("x-chat-admin-key").and_then(|v| v.to_str().ok()).map(str::to_string));
    if body.get("action").and_then(Value::as_str) == Some("set_butler") {
        g.butler_enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    }
    Json(json!({"ok": true, "action": body.get("action"), "bans": [], "butler_enabled": g.butler_enabled}))
}

#[tokio::test]
async fn web_mode_uses_native_room_routes_without_mcp_room_calls() {
    let (sse, _) = broadcast::channel(16);
    let state = WebState {
        mcp_calls: Default::default(),
        sse,
        origin: Default::default(),
        inner: Arc::new(Mutex::new(WebRoomData {
            nick: "rio-nuvem-310".into(),
            tag: String::new(),
            doc_content: "# Doc inicial".into(),
            doc_version: 1,
            doc_ts: 5,
            history: vec![json!({"version": 1, "nick": "rio-nuvem-310", "ts": 5, "content": "# Doc inicial"})],
            messages: vec![],
            seq: 0,
            butler_enabled: true,
            moderate_headers: vec![],
        })),
    };
    let app = Router::new()
        .route("/mcp", post(web_mcp))
        .route("/a-b-c-d-123456789", axum::routing::head(web_head_combo))
        .route("/chat/h/events", get(web_events))
        .route("/chat/h/doc", get(web_get_doc).post(web_post_doc))
        .route("/chat/h/messages", get(web_messages))
        .route("/chat/h/send", post(web_send))
        .route("/chat/h/nick", post(web_nick))
        .route("/chat/h/participants", get(web_participants))
        .route("/chat/h/moderate", post(web_moderate))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    *state.origin.lock().unwrap() = origin.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let c = client(&origin);
    init(&c).await;
    let mut feed = Feed::new(start(c.clone(), SyncOptions { mode: TransportMode::Sse, ..Default::default() }));

    let Event::Ready(info) = feed.next(5, |e| matches!(e, Event::Ready(_))).await else { unreachable!() };
    assert_eq!(info.nick, "rio-nuvem-310");
    assert!(c.is_web());
    feed.next(5, |e| matches!(e, Event::Conn(Conn::Live(Transport::Sse)))).await;

    let sent = c.send("ola web").await.unwrap();
    assert_eq!((sent.seq, sent.nick.as_deref()), (1, Some("rio-nuvem-310")));
    assert_eq!(c.roll_nick().await.unwrap(), "ceu-noz-972");
    assert_eq!(c.nick().as_deref(), Some("ceu-noz-972"));

    match c.save_doc("# Atualizado", 5, false).await.unwrap() {
        fw_room::SaveOutcome::Saved { doc, .. } => assert_eq!((doc.version, doc.updated_at), (2, 15)),
        other => panic!("expected Saved, got {other:?}"),
    }
    match c.save_doc("# Conflito", 5, false).await.unwrap() {
        fw_room::SaveOutcome::Conflict { current_updated_at, .. } => assert_eq!(current_updated_at, 15),
        other => panic!("expected Conflict, got {other:?}"),
    }
    match c.rollback(1).await.unwrap() {
        fw_room::SaveOutcome::Saved { doc, .. } => assert_eq!((doc.content.as_str(), doc.version), ("# Doc inicial", 3)),
        other => panic!("expected Saved rollback, got {other:?}"),
    }

    let list = c.moderate("fwadm_test", "list", None, None).await.unwrap();
    assert_eq!(list["ok"], true);
    let butler = c.set_butler("fwadm_test", false).await.unwrap();
    assert_eq!(butler["butler_enabled"], false);
    assert_eq!(state.inner.lock().unwrap().moderate_headers, vec![Some("fwadm_test".into()), Some("fwadm_test".into())]);

    let sent_file = c.send_file("nota.txt", b"oi", None, true).await.unwrap();
    assert_eq!(sent_file["sent"], true);
    let list_parts = c.participants().await.unwrap();
    assert_eq!(list_parts.iter().map(|p| p.nick.as_str()).collect::<Vec<_>>(), vec!["ceu-noz-972", "butler"]);

    let calls = state.mcp_calls.lock().unwrap();
    assert!(
        !calls.iter().any(|(n, _)| matches!(
            n.as_str(),
            "chat_join"
                | "chat_messages"
                | "chat_send"
                | "chat_send_file"
                | "chat_save_doc"
                | "chat_roll_nick"
                | "chat_moderate"
                | "chat_participants"
                | "chat_wait_events"
        )),
        "unexpected MCP room calls in web mode: {calls:?}"
    );
    assert_eq!(calls.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["upload_file"]);
    feed.session.stop();
}

#[tokio::test]
async fn sse_mention_events_deliver_butler_replies_live_in_standard_and_web_modes() {
    // Standard SSE stream (room join/watch via MCP + /chat/<hash>/events)
    let (mock, origin) = serve(200, vec![]).await;
    let c = client(&origin);
    init(&c).await;
    let mut feed = Feed::new(start(c, SyncOptions { mode: TransportMode::Sse, ..Default::default() }));
    feed.next(5, |e| matches!(e, Event::Conn(Conn::Live(Transport::Sse)))).await;

    mock.sse
        .send((
            "mention".into(),
            json!({
                "seq": 2,
                "nick": "butler",
                "ts": 10,
                "role": "llm",
                "native_assistant": true,
                "text": "Só um momento...",
                "mentions": ["eu-1"],
                "replyTo": 1,
                "replyToRole": "human",
                "mentioned": true
            })
            .to_string(),
        ))
        .unwrap();
    // Duplicate seq arriving right after must be ignored cleanly because cursor advanced.
    mock.sse
        .send((
            "mention".into(),
            json!({"seq": 2, "nick": "butler", "ts": 10, "role": "llm", "native_assistant": true, "text": "dup"}).to_string(),
        ))
        .unwrap();
    mock.sse
        .send((
            "mention".into(),
            json!({
                "seq": 3,
                "nick": "butler",
                "ts": 20,
                "role": "llm",
                "native_assistant": true,
                "text": "Resumo pronto no documento.",
                "mentions": ["eu-1"]
            })
            .to_string(),
        ))
        .unwrap();

    let ev2 = feed.next(5, |e| matches!(e, Event::Messages { messages, .. } if messages[0].seq == 2)).await;
    let Event::Messages { messages, mentioned_me } = ev2 else { unreachable!() };
    assert!(mentioned_me);
    assert!(messages[0].native_assistant);
    assert_eq!(messages[0].mentions, vec!["eu-1".to_string()]);

    let ev3 = feed.next(5, |e| matches!(e, Event::Messages { messages, .. } if messages[0].seq == 3)).await;
    let Event::Messages { messages: m3, mentioned_me: mm3 } = ev3 else { unreachable!() };
    assert!(mm3, "event: mention must mark mentioned_me=true even without explicit `mentioned` bool");
    assert_eq!(m3[0].text, "Resumo pronto no documento.");
    feed.session.stop();

    // Native web-mode SSE stream (/chat/<hash>/events)
    let (sse, _) = broadcast::channel(16);
    let state = WebState {
        mcp_calls: Default::default(),
        sse,
        origin: Default::default(),
        inner: Arc::new(Mutex::new(WebRoomData {
            nick: "rio-nuvem-310".into(),
            tag: String::new(),
            doc_content: "# Doc".into(),
            doc_version: 1,
            doc_ts: 5,
            history: vec![],
            messages: vec![],
            seq: 1,
            butler_enabled: true,
            moderate_headers: vec![],
        })),
    };
    let app = Router::new()
        .route("/mcp", post(web_mcp))
        .route("/a-b-c-d-123456789", axum::routing::head(web_head_combo))
        .route("/chat/h/events", get(web_events))
        .route("/chat/h/doc", get(web_get_doc))
        .route("/chat/h/messages", get(web_messages))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_origin = format!("http://{}", listener.local_addr().unwrap());
    *state.origin.lock().unwrap() = web_origin.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let wc = client(&web_origin);
    init(&wc).await;
    let mut wfeed = Feed::new(start(wc, SyncOptions { mode: TransportMode::Sse, ..Default::default() }));
    wfeed.next(5, |e| matches!(e, Event::Conn(Conn::Live(Transport::Sse)))).await;

    state
        .sse
        .send((
            "mention".into(),
            json!({
                "seq": 2,
                "nick": "butler",
                "ts": 30,
                "role": "llm",
                "native_assistant": true,
                "text": "Aqui está a resposta no modo web.",
                "mentions": ["rio-nuvem-310"],
                "mentioned": true
            })
            .to_string(),
        ))
        .unwrap();

    let wev = wfeed.next(5, |e| matches!(e, Event::Messages { messages, .. } if messages[0].seq == 2)).await;
    let Event::Messages { messages: wm, mentioned_me: wmm } = wev else { unreachable!() };
    assert!(wmm);
    assert!(wm[0].native_assistant);
    assert_eq!(wm[0].text, "Aqui está a resposta no modo web.");
    wfeed.session.stop();
}
