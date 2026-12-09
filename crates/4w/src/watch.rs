//! `4w room watch ROOM`: live TUI on a TTY, one JSON object per line otherwise (`--jsonl`).

use crate::args::{self, flag, string};
use crate::util::{LlmFlags, exact, parse_non_negative_int};
use fw_core::lang::trs;
use fw_core::mcp::Mcp;
use fw_core::sanitize::text_safe;
use fw_core::{Error, Result};
use fw_room::{Auth, Conn, Event, Role, RoomClient, SyncOptions, TransportMode};
use serde_json::{Value, json};
use std::io::Write;

pub const WATCH_USAGE: &str = "room watch ROOM [--nick NICK] [--llm-key KEY | --key-file FILE | --from-history] [--llm-name NAME] [--tagid TAG] [--since N] [--poll-timeout S] [--mentions-only] [--transport auto|sse|poll] [--admin-key-file FILE] [--no-mouse] [--jsonl]";

pub struct WatchOptions {
    pub admin_key: Option<String>,
    pub room: String,
    pub client: RoomClient,
    pub sync: SyncOptions,
    pub mouse: bool,
}

fn role(r: Role) -> &'static str {
    match r {
        Role::Human => "human",
        Role::Llm => "llm",
        Role::Other => "other",
    }
}

fn message_json(m: &fw_room::Message) -> Value {
    let mut v = json!({ "seq": m.seq, "nick": m.nick, "ts": m.ts, "role": role(m.role), "text": m.text });
    if let Some(url) = &m.file_url {
        v["file_url"] = json!(url);
    }
    if m.native_assistant {
        v["nativeAssistant"] = json!(true);
    }
    v
}

/// JSON line for an event (None for events that are not part of the JSONL contract).
pub fn event_json(event: &Event, room: &str) -> Option<Value> {
    Some(match event {
        Event::Ready(info) => {
            let mut v = json!({ "kind": "ready", "room": room });
            if !info.nick.is_empty() {
                v["nick"] = json!(info.nick);
            }
            if let Some(tag) = &info.tagid {
                v["tagid"] = json!(tag);
            }
            if let Some(link) = &info.link {
                v["link"] = json!(link);
            }
            v
        }
        Event::Messages { messages, mentioned_me } => json!({
            "kind": "messages",
            "messages": messages.iter().map(message_json).collect::<Vec<_>>(),
            "mentionedMe": mentioned_me,
        }),
        Event::Presence(list) => json!({
            "kind": "participants",
            "participants": list.iter().map(|p| {
                let mut v = json!({ "nick": p.nick, "role": role(p.role) });
                if let Some(t) = &p.tagid { v["tagid"] = json!(t); }
                if p.native { v["native"] = json!(true); }
                if let Some(m) = &p.model { v["model"] = json!(m); }
                if let Some(s) = &p.status { v["status"] = json!(s); }
                v
            }).collect::<Vec<_>>(),
        }),
        Event::Doc { doc, initial, .. } => {
            let mut v = json!({ "kind": "doc", "updatedAt": doc.updated_at, "version": doc.version, "content": doc.content });
            if *initial {
                v["initial"] = json!(true);
            }
            v
        }
        Event::Conn(Conn::Live(_)) => json!({ "kind": "status", "state": "connected" }),
        Event::Conn(Conn::Reconnecting { in_secs, reason }) => {
            json!({ "kind": "status", "state": "reconnecting", "detail": reason, "retryInSeconds": in_secs })
        }
        Event::Conn(Conn::Ended(reason)) => json!({ "kind": "ended", "reason": reason }),
        Event::Conn(Conn::Connecting) | Event::NickChanged(_) | Event::Expires(_) => return None,
    })
}

fn parse_transport(raw: Option<&str>) -> Result<TransportMode> {
    match raw {
        None | Some("auto") => Ok(TransportMode::Auto),
        Some("sse") => Ok(TransportMode::Sse),
        Some("poll") => Ok(TransportMode::Poll),
        Some(other) => Err(Error::usage(trs(
            format!("Unknown --transport '{other}'. Use auto, sse or poll."),
            format!("--transport '{other}' desconhecido. Use auto, sse ou poll."),
            format!("--transport '{other}' desconocido. Use auto, sse o poll."),
        ))),
    }
}

/// Builds the client and sync options from `room watch` / `room open` arguments.
pub fn parse(rest: &[String]) -> Result<(WatchOptions, bool)> {
    let p = args::parse(
        rest,
        &[
            string("nick"),
            string("llm-key"),
            string("llm-name"),
            string("tagid"),
            string("key-file"),
            flag("from-history"),
            string("since"),
            string("poll-timeout"),
            flag("mentions-only"),
            string("transport"),
            string("admin-key-file"),
            flag("mouse"),
            flag("no-mouse"),
            flag("jsonl"),
        ],
    )?;
    exact(&p.positionals, 1, WATCH_USAGE)?;
    let room = p.positionals[0].clone();
    let since = parse_non_negative_int(p.get("since"), "--since")?.unwrap_or(0);
    let poll_timeout_secs = parse_non_negative_int(p.get("poll-timeout"), "--poll-timeout")?.unwrap_or(25);
    if !(1..=55).contains(&poll_timeout_secs) {
        return Err(Error::usage(trs(
            "--poll-timeout must be between 1 and 55 seconds.",
            "--poll-timeout deve estar entre 1 e 55 segundos.",
            "--poll-timeout debe estar entre 1 y 55 segundos.",
        )));
    }
    let transport = parse_transport(p.get("transport"))?;
    let resolved = LlmFlags::from(&p).resolve(Some(&room))?;
    let pick =
        |name: &str| resolved.iter().find(|(k, _)| *k == name).and_then(|(_, v)| v.as_ref()).and_then(Value::as_str).map(str::to_string);
    let auth = Auth { llm_key: pick("llm_key"), llm_name: pick("llm_name"), tagid: pick("tagid") };
    let admin_key = match p.get("admin-key-file") {
        Some(path) => Some(fw_core::secrets::read_secret_file(path, "--admin-key-file")?.to_string()),
        None => std::env::var("FOURWORDS_ADMIN_KEY").ok().filter(|k| !k.trim().is_empty()),
    };
    let mcp = Mcp::new(None)?;
    let web_url = fw_core::vault::room_url_for(&room);
    let client = RoomClient::new(mcp, room.clone(), auth).with_fixed_nick(p.get("nick").map(str::to_string)).with_web_url(web_url);
    let sync = SyncOptions { since, mode: transport, poll_timeout_secs, mentions_only: p.flag("mentions-only") };
    Ok((WatchOptions { admin_key, room, client, sync, mouse: !p.flag("no-mouse") }, p.flag("jsonl")))
}

fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb")
}

pub async fn run(rest: &[String]) -> Result<()> {
    let (opts, jsonl) = parse(rest)?;
    opts.client.mcp().ensure_ready(false).await?;
    if !jsonl && interactive() {
        let _ = fw_tui::run_room(fw_tui::RoomLaunch {
            client: opts.client,
            sync: opts.sync,
            mouse: opts.mouse,
            owner_admin_key: opts.admin_key.clone(),
            llm_prompt: fw_core::vault::llm_prompt_for(&opts.room),
            vault_link: None,
        })
        .await?;
        return Ok(());
    }
    stream_jsonl(opts).await
}

/// Script/agent mode: stream events as JSON lines until SIGINT/SIGTERM or the room ends.
async fn stream_jsonl(opts: WatchOptions) -> Result<()> {
    let mut session = fw_room::start(opts.client, opts.sync);
    let mut ended = false;
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(unix)]
    let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    loop {
        #[cfg(unix)]
        let signal = async {
            tokio::select! {
                _ = term.recv() => {}
                _ = hup.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        };
        #[cfg(not(unix))]
        let signal = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        tokio::select! {
            _ = signal => break,
            event = session.events.recv() => {
                let Some(event) = event else { break };
                let Some(value) = event_json(&event, &opts.room) else { continue };
                if matches!(event, Event::Conn(Conn::Ended(_))) {
                    ended = true;
                }
                let line = text_safe(&serde_json::to_string(&value)?).replace('\u{2028}', " ");
                // text_safe maps \n to itself, but JSON strings never contain raw newlines.
                let mut out = std::io::stdout().lock();
                if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                    break; // reader went away (EPIPE)
                }
                if ended {
                    break;
                }
            }
        }
    }
    session.stop();
    if ended {
        // `ended` already carried the reason; exit non-zero for scripts.
        return Err(Error::other(trs("Room unavailable.", "Sala indisponível.", "Sala no disponible.")));
    }
    Ok(())
}

fn force_json(rest: &[String]) -> bool {
    rest.iter().any(|a| a == "--json") || !interactive()
}

/// `4w room create` on a TTY creates the room and opens the workspace; with `--json`, or without a
/// TTY, it prints the JSON credentials exactly like before (scripts and agents keep working).
pub async fn create_and_open(rest: &[String]) -> Result<Option<crate::commands::Output>> {
    if force_json(rest) {
        return Ok(None);
    }
    let parsed = args::parse(
        rest,
        &[string("doc"), string("message"), string("llm-name"), string("tagid"), string("word-lang"), flag("no-open"), flag("no-join")],
    )?;
    let has_llm_name = parsed.get("llm-name").is_some() || std::env::var("FOURWORDS_LLM_NAME").ok().is_some_and(|v| !v.is_empty());
    let human_tagid = if !has_llm_name { crate::util::resolve_tagid(parsed.get("tagid"))? } else { None };
    let mut args = vec!["room".to_string(), "create".to_string()];
    args.extend(rest.iter().filter(|a| *a != "--no-open").cloned());
    if !has_llm_name && !args.iter().any(|a| a == "--no-join") {
        // The owner joins as the room's human participant; avoid the server adding a ghost 4w-<n> agent.
        args.push("--no-join".to_string());
    }
    let output = crate::commands::execute(&args, &crate::commands::Ctx { input: None }).await?;
    let crate::commands::Output::Json(created) = output else { return Ok(None) };
    if parsed.flag("no-open") {
        return Ok(Some(crate::commands::Output::Json(created)));
    }
    let web_url = created.get("url").and_then(Value::as_str).map(str::to_string);
    let link = created
        .get("fourwords_url")
        .and_then(Value::as_str)
        .or(web_url.as_deref())
        .ok_or_else(|| Error::protocol("chat_create returned no room link"))?
        .to_string();
    let admin = created.get("admin_key").and_then(Value::as_str).map(str::to_string);
    let llm_prompt = created.get("llm_prompt").and_then(Value::as_str).map(str::to_string);
    let mcp = Mcp::new(None)?;
    mcp.ensure_ready(false).await?;
    let auth = Auth { tagid: human_tagid, ..Default::default() };
    let client = RoomClient::new(mcp, link.clone(), auth).with_web_url(web_url);
    let outcome = fw_tui::run_room(fw_tui::RoomLaunch {
        client,
        sync: SyncOptions::default(),
        mouse: true,
        owner_admin_key: admin,
        llm_prompt,
        vault_link: Some(link.clone()),
    })
    .await?;
    if outcome == fw_tui::RoomOutcome::Back {
        println!(
            "{}",
            trs(
                format!("Room: {link}\nCredentials stay in the local vault for 24 h (4w history)."),
                format!("Sala: {link}\nAs credenciais ficam no cofre local por 24 h (4w history)."),
                format!("Sala: {link}\nLas credenciales quedan en la bóveda local por 24 h (4w history)."),
            )
        );
    }
    Ok(Some(crate::commands::Output::Json(Value::Null)))
}
