//! Script commands: every `4w COMMAND` that prints JSON. Behavior, flags and messages follow
//! the TypeScript CLI (`src/commands.ts`), which is the executable specification.

use crate::args::{self, Opt, flag, string, string_short};
use crate::getlink::{RawPayload, fetch_link};
use crate::util::*;
use fw_core::lang::{self, Lang, tr, trs};
use fw_core::mcp::Mcp;
use fw_core::{Error, Result, config, crypto, vault};
use serde_json::{Value, json};

pub struct Ctx {
    /// Replaces stdin for `-` arguments (used when a TUI drives the commands).
    pub input: Option<String>,
}

pub enum Output {
    Json(Value),
    /// `get --raw`: bytes/text written verbatim; `meta` is still recorded in the vault.
    Raw {
        meta: Value,
        payload: RawPayload,
    },
}

const LLM_OPTS: [Opt; 5] = [string("llm-key"), string("llm-name"), string("tagid"), string("key-file"), flag("from-history")];

fn with_llm(extra: &[Opt]) -> Vec<Opt> {
    let mut all = extra.to_vec();
    all.extend_from_slice(&LLM_OPTS);
    all
}

fn unknown_command(command: &str) -> Error {
    Error::usage(trs(
        format!("Unknown command: {command}. See 4w --help."),
        format!("Comando desconhecido: {command}. Consulte 4w --help."),
        format!("Comando desconocido: {command}. Consulte 4w --help."),
    ))
}

#[derive(Clone, Default)]
struct Keys {
    notify: Option<String>,
    pro: Option<String>,
}

pub async fn execute(raw_args: &[String], ctx: &Ctx) -> Result<Output> {
    let (after_notify, flag_notify) = extract_global_notify(raw_args)?;
    let (args, flag_pro) = extract_global_pro_key(&after_notify)?;
    let notify = match flag_notify {
        Some(key) => Some(key),
        None if fw_core::mcp::has_notify_override() => fw_core::mcp::default_notify(),
        None => normalize_notify_key(std::env::var("FOURWORDS_NOTIFY_KEY").ok().as_deref())?,
    };
    let pro = match flag_pro {
        Some(p) => resolve_pro_key(Some(p))?,
        None if fw_core::mcp::has_pro_key_override() => fw_core::mcp::default_pro_key(),
        None => resolve_pro_key(None)?,
    };
    let keys = Keys { notify, pro };
    let Some((command, rest)) = args.split_first() else {
        return Err(unknown_command("undefined"));
    };
    let output = match command.as_str() {
        "doctor" => doctor(rest, &keys).await?,
        "update" => crate::update::command(rest).await?,
        "uninstall" => crate::update::uninstall(rest).await?,
        "lang" => lang_command(rest)?,
        "history" => history_command(rest)?,
        "get" => return get_command(rest, &keys).await,
        "delete" => {
            exact(rest, 1, "delete DELETE_URL")?;
            let mcp = ready(&keys, false).await?;
            mcp.call("delete_content", json!({ "delete_url": rest[0] })).await?
        }
        "text" => text_command(rest, ctx, &keys).await?,
        "file" => file_command(rest, &keys).await?,
        "room" => room_command(rest, ctx, &keys).await?,
        "mcp" => return mcp_command(rest, ctx, &keys).await,
        other => return Err(unknown_command(other)),
    };
    let full = match (command.as_str(), rest.first()) {
        ("room", Some(action)) => format!("room {action}"),
        _ => command.clone(),
    };
    vault::save_entry(&full, &output);
    Ok(Output::Json(output))
}

async fn ready(keys: &Keys, force: bool) -> Result<Mcp> {
    let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
    mcp.ensure_ready(force).await?;
    Ok(mcp)
}

async fn doctor(rest: &[String], keys: &Keys) -> Result<Value> {
    exact(rest, 0, "doctor")?;
    let mcp = ready(keys, true).await?;
    let tools = mcp.list().await?;
    let (server_info, capabilities, protocol) = mcp.server_metadata().await;
    let mut out = json!({ "ok": true, "version": fw_core::VERSION, "tools": tools.len() });
    if let Some(info) = server_info {
        out["server"] = info;
        out["protocol"] = json!(protocol);
    }
    if let Some(caps) = capabilities {
        if caps.get("prompts").is_some()
            && let Ok(prompts) = mcp.list_prompts().await
        {
            out["prompts"] = json!(prompts.len());
        }
        if caps.get("resources").is_some() {
            if let Ok(resources) = mcp.list_resources().await {
                out["resources"] = json!(resources.len());
            }
            if let Ok(templates) = mcp.list_resource_templates().await {
                out["resource_templates"] = json!(templates.len());
            }
        }
    }
    Ok(out)
}

fn lang_command(rest: &[String]) -> Result<Value> {
    if rest.len() > 1 {
        return Err(usage("lang [en|ptbr|es]"));
    }
    let available = json!(["en", "ptbr", "es"]);
    let path = |p: Option<std::path::PathBuf>| p.map(|p| Value::String(p.to_string_lossy().into_owned())).unwrap_or(Value::Null);
    let Some(wanted) = rest.first() else {
        return Ok(json!({
            "ok": true,
            "lang": lang::resolve().code(),
            "saved": config::saved_lang().map(|l| Value::String(l.code().into())).unwrap_or(Value::Null),
            "available": available,
            "config_file": path(config::config_path()),
        }));
    };
    let Some(target) = lang::normalize(Some(wanted)) else {
        return Err(Error::usage(format!("Invalid language / Idioma inválido: {wanted}. Use: en, ptbr, es.")));
    };
    let file = config::save_lang(target)?;
    let message = match target {
        Lang::En => "Default language updated and saved on this machine: English (en).",
        Lang::PtBr => "Idioma padrão alterado e salvo nesta máquina: Português (ptbr).",
        Lang::Es => "Idioma predeterminado cambiado y guardado en esta máquina: Español (es).",
    };
    Ok(json!({
        "ok": true, "lang": target.code(), "saved": true, "available": available,
        "config_file": path(file), "message": message,
    }))
}

fn history_command(rest: &[String]) -> Result<Value> {
    let p = args::parse(rest, &[flag("clear")])?;
    exact(&p.positionals, 0, "history [--clear]")?;
    if p.flag("clear") {
        vault::clear();
        return Ok(json!({ "ok": true, "cleared": true }));
    }
    let items = vault::load();
    Ok(json!({ "ok": true, "count": items.len(), "items": items }))
}

async fn get_command(rest: &[String], keys: &Keys) -> Result<Output> {
    let p = args::parse(rest, &[string_short("output", 'o'), flag("raw"), string("key")])?;
    exact(&p.positionals, 1, "get LINK_OR_COMBO [--output FILE] [--raw] [--key KEY]")?;
    let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
    let (meta, raw) = fetch_link(mcp.endpoint(), &p.positionals[0], p.get("output"), p.flag("raw"), p.get("key")).await?;
    vault::save_entry("get", &meta);
    Ok(match raw {
        Some(payload) => Output::Raw { meta, payload },
        None => Output::Json(meta),
    })
}

/// Burn-after-reading is ON unless `--no-burn` is given.
fn burn_flag(p: &args::Parsed) -> bool {
    !p.flag("no-burn")
}

async fn text_command(rest: &[String], ctx: &Ctx, keys: &Keys) -> Result<Value> {
    let p = args::parse(rest, &[flag("burn"), flag("no-burn"), flag("encrypt"), string("file"), string("word-lang")])?;
    let burn = burn_flag(&p);
    let encrypt = p.flag("encrypt");
    let word_lang = resolve_word_lang(p.get("word-lang"))?;
    let path = p.get("file");
    exact(
        &p.positionals,
        if path.is_none() { 1 } else { 0 },
        "text TEXT|-|--file FILE [--burn|--no-burn] [--encrypt] [--word-lang pt|en|es]",
    )?;
    let mut content = match (path, p.positionals.first()) {
        (Some(path), _) => read_text(path, 100_000, ctx.input.as_deref()).await?,
        (None, Some(arg)) if arg == "-" => read_text("-", 100_000, ctx.input.as_deref()).await?,
        (None, Some(arg)) => arg.clone(),
        (None, None) => String::new(),
    };
    if content.trim().is_empty() || content.len() > 100_000 {
        return Err(Error::usage(trs(
            "Provide UTF-8 text from 1 to 100,000 bytes.",
            "Informe texto UTF-8 de 1 a 100.000 bytes.",
            "Indique texto UTF-8 de 1 a 100.000 bytes.",
        )));
    }
    let mut key = None;
    if encrypt {
        let (payload, k) = crypto::encrypt_text(&content)?;
        content = payload;
        key = Some(k);
    }
    let mcp = ready(keys, false).await?;
    let out = mcp
        .call("upload_text", compact(vec![("content", s(&content)), ("burn", Some(Value::Bool(burn))), ("lang", opt_s(word_lang))]))
        .await?;
    Ok(match key {
        Some(k) => crypto::attach_key_fragment(out, &k),
        None => out,
    })
}

fn file_stream_body(path: &str) -> Result<reqwest::Body> {
    let file = std::fs::File::open(path)?;
    let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file));
    Ok(reqwest::Body::wrap_stream(stream))
}

async fn file_command(rest: &[String], keys: &Keys) -> Result<Value> {
    let p = args::parse(rest, &[flag("burn"), flag("no-burn"), flag("encrypt"), flag("stream"), string("type"), string("word-lang")])?;
    let burn = burn_flag(&p);
    let encrypt = p.flag("encrypt");
    let word_lang = resolve_word_lang(p.get("word-lang"))?;
    exact(&p.positionals, 1, "file FILE [--burn|--no-burn] [--stream] [--encrypt] [--type MIME] [--word-lang pt|en|es]")?;
    let path = p.positionals[0].as_str();
    let use_stream_flag = p.flag("stream");
    let mime = p.get("type");
    let size = file_stat_size(path, MAX_STREAM_FILE).await?;
    let content_type = mime.unwrap_or("application/octet-stream");
    let name = file_name(path);

    if !encrypt && (use_stream_flag || size > MAX_FILE) {
        let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
        return mcp.upload_file_stream(&name, file_stream_body(path)?, Some(size), burn, content_type, word_lang).await;
    }
    let raw = file_bytes(path, if encrypt { MAX_FILE - 64 } else { MAX_FILE }).await?;
    let (payload, key) = if encrypt {
        let (blob, key) = crypto::encrypt_file(&raw)?;
        (blob, Some(key))
    } else {
        (raw, None)
    };
    let out = if use_stream_flag {
        let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
        let len = payload.len() as u64;
        mcp.upload_file_stream(&name, reqwest::Body::from(payload), Some(len), burn, content_type, word_lang).await?
    } else {
        use base64::Engine;
        let mcp = ready(keys, false).await?;
        mcp.call(
            "upload_file",
            compact(vec![
                ("filename", s(&name)),
                ("content_base64", s(&base64::engine::general_purpose::STANDARD.encode(&payload))),
                ("content_type", opt_s(mime)),
                ("burn", Some(Value::Bool(burn))),
                ("lang", opt_s(word_lang)),
            ]),
        )
        .await?
    };
    Ok(match key {
        Some(k) => crypto::attach_key_fragment(out, &k),
        None => out,
    })
}

async fn read_json_object(raw: &str, ctx: &Ctx) -> Result<Value> {
    let text = if raw == "-" { read_text("-", 40 * 1024 * 1024, ctx.input.as_deref()).await? } else { raw.to_string() };
    let params: Value = serde_json::from_str(&text).map_err(|e| Error::usage(e.to_string()))?;
    if !params.is_object() {
        return Err(Error::usage(trs("Expected a JSON object.", "Esperava um objeto JSON.", "Se esperaba un objeto JSON.")));
    }
    Ok(params)
}

async fn mcp_command(rest: &[String], ctx: &Ctx, keys: &Keys) -> Result<Output> {
    let usage_line =
        || Error::usage(format!("{}: 4w mcp <list|call|discover|prompts|prompt|resources|read|skill> [ARGS]", tr("Usage", "Uso", "Uso")));
    match rest.first().map(String::as_str) {
        Some("list") => {
            exact(rest, 1, "mcp list")?;
            let mcp = ready(keys, false).await?;
            Ok(Output::Json(Value::Array(mcp.list().await?)))
        }
        Some("discover") => {
            exact(rest, 1, "mcp discover")?;
            let mcp = ready(keys, false).await?;
            Ok(Output::Json(mcp.discover().await?))
        }
        Some("prompts") => {
            exact(rest, 1, "mcp prompts")?;
            let mcp = ready(keys, false).await?;
            Ok(Output::Json(Value::Array(mcp.list_prompts().await?)))
        }
        Some("prompt") => {
            let p = args::parse(&rest[1..], &[flag("raw")])?;
            if p.positionals.is_empty() || p.positionals.len() > 2 {
                return Err(usage("mcp prompt NAME [JSON|-] [--raw]"));
            }
            let name = &p.positionals[0];
            let raw = p.positionals.get(1).map(String::as_str).unwrap_or("{}");
            let params = read_json_object(raw, ctx).await?;
            let mcp = ready(keys, false).await?;
            let meta = mcp.get_prompt(name, params).await?;
            if p.flag("raw") {
                let text = meta
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|msgs| {
                        msgs.iter().filter_map(|m| m.pointer("/content/text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n\n")
                    })
                    .unwrap_or_default();
                return Ok(Output::Raw { meta, payload: RawPayload { text: Some(text), bytes: Vec::new() } });
            }
            Ok(Output::Json(meta))
        }
        Some("resources") => {
            exact(rest, 1, "mcp resources")?;
            let mcp = ready(keys, false).await?;
            let resources = mcp.list_resources().await?;
            let templates = mcp.list_resource_templates().await?;
            Ok(Output::Json(json!({ "ok": true, "resources": resources, "resourceTemplates": templates })))
        }
        Some("read") | Some("skill") => {
            let is_skill = rest[0] == "skill";
            let p = args::parse(&rest[1..], &[flag("raw")])?;
            let uri = if is_skill {
                exact(&p.positionals, 0, "mcp skill [--raw]")?;
                "skill://fourwords-collaboration/SKILL.md"
            } else {
                exact(&p.positionals, 1, "mcp read URI [--raw]")?;
                p.positionals[0].as_str()
            };
            let mcp = ready(keys, false).await?;
            let meta = mcp.read_resource(uri).await?;
            if p.flag("raw") {
                let item = meta.get("contents").and_then(Value::as_array).and_then(|c| c.first());
                if let Some(text) = item.and_then(|c| c.get("text")).and_then(Value::as_str) {
                    return Ok(Output::Raw { meta: meta.clone(), payload: RawPayload { text: Some(text.to_string()), bytes: Vec::new() } });
                }
                if let Some(b64) = item.and_then(|c| c.get("blob")).and_then(Value::as_str) {
                    use base64::Engine;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| Error::protocol(e.to_string()))?;
                    return Ok(Output::Raw { meta, payload: RawPayload { text: None, bytes } });
                }
                return Ok(Output::Raw { meta, payload: RawPayload { text: Some(String::new()), bytes: Vec::new() } });
            }
            Ok(Output::Json(meta))
        }
        Some("call") if (2..=3).contains(&rest.len()) => {
            let name = &rest[1];
            let raw = rest.get(2).map(String::as_str).unwrap_or("{}");
            let params = read_json_object(raw, ctx).await?;
            let mcp = ready(keys, false).await?;
            let out = mcp.call(name, params).await?;
            vault::save_entry("mcp call", &out);
            Ok(Output::Json(out))
        }
        _ => Err(usage_line()),
    }
}

// ---- rooms ------------------------------------------------------------------------------------

fn auth_pairs(p: &args::Parsed, room: Option<&str>) -> Result<Vec<(&'static str, Option<Value>)>> {
    LlmFlags::from(p).resolve(room)
}

async fn room_command(rest: &[String], ctx: &Ctx, keys: &Keys) -> Result<Value> {
    let Some((action, room_args)) = rest.split_first() else {
        return Err(Error::usage(trs(
            "Unknown room action. See 4w --help.",
            "Ação de sala desconhecida. Consulte 4w --help.",
            "Acción de sala desconocida. Consulte 4w --help.",
        )));
    };
    match action.as_str() {
        "create" => {
            let p = args::parse(
                room_args,
                &[string("doc"), string("message"), string("llm-name"), string("tagid"), string("word-lang"), flag("no-join")],
            )?;
            exact(
                &p.positionals,
                0,
                "room create [--doc FILE] [--message TEXT] [--llm-name NAME] [--tagid TAG] [--word-lang pt|en|es] [--no-join]",
            )?;
            let markdown = match p.get("doc") {
                Some(path) => Some(read_text(path, MAX_MARKDOWN_BYTES, ctx.input.as_deref()).await?),
                None => None,
            };
            if let Some(m) = markdown.as_deref() {
                check_markdown_len(m)?;
            }
            let llm_name =
                p.get("llm-name").map(str::to_string).or_else(|| std::env::var("FOURWORDS_LLM_NAME").ok().filter(|v| !v.is_empty()));
            let no_join = p.flag("no-join") || llm_name.is_none();
            let tagid = resolve_tagid(p.get("tagid"))?;
            let word_lang = resolve_word_lang(p.get("word-lang"))?;
            let args = compact(vec![
                ("initial_markdown", markdown.map(Value::String)),
                ("initial_message", opt_s(p.get("message"))),
                ("llm_name", llm_name.map(Value::String)),
                ("tagid", (!no_join).then_some(tagid).flatten().map(Value::String)),
                ("lang", opt_s(word_lang)),
                ("join_on_create", no_join.then_some(Value::Bool(false))),
            ]);
            ready(keys, false).await?.call("chat_create", args).await
        }
        "messages" => {
            let p = args::parse(room_args, &with_llm(&[string("since"), flag("mentions-only"), string("nick")]))?;
            exact(&p.positionals, 1, "room messages ROOM [--since N] [--mentions-only] [--nick NICK]")?;
            let room = p.positionals[0].as_str();
            let mut pairs = vec![
                ("url", s(room)),
                ("since", parse_non_negative_int(p.get("since"), "--since")?.map(Value::from)),
                ("mentions_only", p.flag("mentions-only").then_some(Value::Bool(true))),
                ("nick", opt_s(p.get("nick"))),
            ];
            pairs.extend(auth_pairs(&p, Some(room))?);
            ready(keys, false).await?.call("chat_messages", compact(pairs)).await
        }
        "join" | "doc" | "participants" | "nick" => {
            let p = args::parse(room_args, &LLM_OPTS)?;
            exact(&p.positionals, 1, &format!("room {action} ROOM"))?;
            let room = p.positionals[0].as_str();
            let tool = match action.as_str() {
                "join" => "chat_join",
                "doc" => "chat_get_doc",
                "participants" => "chat_participants",
                _ => "chat_roll_nick",
            };
            let mut pairs = vec![("url", s(room))];
            pairs.extend(auth_pairs(&p, Some(room))?);
            ready(keys, false).await?.call(tool, compact(pairs)).await
        }
        "register-llm" => {
            let p = args::parse(room_args, &LLM_OPTS)?;
            exact(&p.positionals, 1, "room register-llm ROOM --llm-key KEY [--llm-name NAME] [--tagid TAG]")?;
            let room = p.positionals[0].as_str();
            let auth = auth_pairs(&p, Some(room))?;
            let has_key =
                auth.iter().any(|(k, v)| *k == "llm_key" && v.as_ref().and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()));
            if !has_key {
                return Err(Error::usage(trs(
                    "Provide --llm-key or set FOURWORDS_LLM_KEY.",
                    "Informe --llm-key ou defina FOURWORDS_LLM_KEY.",
                    "Indique --llm-key o defina FOURWORDS_LLM_KEY.",
                )));
            }
            let mut pairs = vec![("url", s(room))];
            pairs.extend(auth);
            ready(keys, false).await?.call("chat_register_llm", compact(pairs)).await
        }
        "send" => {
            let p = args::parse(
                room_args,
                &with_llm(&[string("nick"), string("file-url"), string("file-format"), string("filename"), string("delete-url")]),
            )?;
            let file_url = p.get("file-url");
            let count_ok = if file_url.is_some() { (1..=2).contains(&p.positionals.len()) } else { p.positionals.len() == 2 };
            if !count_ok {
                return Err(usage("room send ROOM TEXT|- [--nick NICK] [--file-url URL] [--file-format FMT] [--filename NAME]"));
            }
            let room = p.positionals[0].as_str();
            let text = match p.positionals.get(1).map(String::as_str) {
                Some("-") => Some(read_text("-", MAX_MESSAGE_BYTES, ctx.input.as_deref()).await?),
                Some(t) => Some(t.to_string()),
                None => None,
            };
            if let Some(t) = text.as_deref()
                && t.chars().count() > MAX_MESSAGE_CHARS
            {
                return Err(message_too_long());
            }
            let mut pairs = vec![
                ("url", s(room)),
                ("text", text.map(Value::String)),
                ("nick", opt_s(p.get("nick"))),
                ("file_url", opt_s(file_url)),
                ("file_format", opt_s(p.get("file-format"))),
                ("filename", opt_s(p.get("filename"))),
                ("delete_url", opt_s(p.get("delete-url"))),
            ];
            pairs.extend(auth_pairs(&p, Some(room))?);
            ready(keys, false).await?.call("chat_send", compact(pairs)).await
        }
        "send-file" => {
            use base64::Engine;
            let p = args::parse(
                room_args,
                &with_llm(&[
                    string("text"),
                    string("nick"),
                    flag("burn"),
                    flag("no-burn"),
                    flag("stream"),
                    flag("encrypt"),
                    string("type"),
                    string("word-lang"),
                ]),
            )?;
            exact(&p.positionals, 2, "room send-file ROOM FILE [--text MESSAGE] [--burn|--no-burn] [--stream] [--encrypt] [--type MIME]")?;
            let room = p.positionals[0].as_str();
            let file = p.positionals[1].as_str();
            let burn = burn_flag(&p);
            let encrypt = p.flag("encrypt");
            let stream_flag = p.flag("stream");
            let word_lang = resolve_word_lang(p.get("word-lang"))?;
            let mime = p.get("type");
            let content_type = mime.unwrap_or("application/octet-stream");
            let name = file_name(file);
            let auth = auth_pairs(&p, Some(room))?;

            if !encrypt && !stream_flag {
                let size = file_stat_size(file, MAX_STREAM_FILE).await?;
                if size <= MAX_FILE {
                    let bytes = file_bytes(file, MAX_FILE).await?;
                    let mut pairs = vec![
                        ("url", s(room)),
                        ("filename", s(&name)),
                        ("content_base64", s(&base64::engine::general_purpose::STANDARD.encode(bytes))),
                        ("text", opt_s(p.get("text"))),
                        ("nick", opt_s(p.get("nick"))),
                        ("burn", Some(Value::Bool(burn))),
                    ];
                    pairs.extend(auth);
                    return ready(keys, false).await?.call("chat_send_file", compact(pairs)).await;
                }
            }

            let size = file_stat_size(file, MAX_STREAM_FILE).await?;
            let uploaded = if !encrypt {
                let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
                mcp.upload_file_stream(&name, file_stream_body(file)?, Some(size), burn, content_type, word_lang).await?
            } else {
                let raw = file_bytes(file, MAX_FILE - 64).await?;
                let (blob, enc_key) = crypto::encrypt_file(&raw)?;
                let out = if stream_flag {
                    let mcp = Mcp::new_with_keys(keys.notify.clone(), keys.pro.clone())?;
                    let len = blob.len() as u64;
                    mcp.upload_file_stream(&name, reqwest::Body::from(blob), Some(len), burn, content_type, word_lang).await?
                } else {
                    let mcp = ready(keys, false).await?;
                    mcp.call(
                        "upload_file",
                        compact(vec![
                            ("filename", s(&name)),
                            ("content_base64", s(&base64::engine::general_purpose::STANDARD.encode(&blob))),
                            ("content_type", opt_s(mime)),
                            ("burn", Some(Value::Bool(burn))),
                            ("lang", opt_s(word_lang)),
                        ]),
                    )
                    .await?
                };
                crypto::attach_key_fragment(out, &enc_key)
            };

            let file_url = uploaded
                .get("fourwords_url")
                .or_else(|| uploaded.get("url"))
                .and_then(Value::as_str)
                .ok_or_else(|| Error::protocol("upload returned no link"))?
                .to_string();
            let delete_url = uploaded.get("delete_url").or_else(|| uploaded.get("deleteUrl")).and_then(Value::as_str).map(str::to_string);
            let msg_text = p.get("text").unwrap_or(&name);
            let mut pairs = vec![
                ("url", s(room)),
                ("text", s(msg_text)),
                ("file_url", s(&file_url)),
                ("filename", s(&name)),
                ("delete_url", delete_url.as_deref().map(Value::from)),
                ("nick", opt_s(p.get("nick"))),
            ];
            pairs.extend(auth);
            let mut sent = ready(keys, false).await?.call("chat_send", compact(pairs)).await?;
            if let Value::Object(map) = &mut sent {
                map.entry("file_url").or_insert_with(|| Value::String(file_url));
                if let Some(del) = delete_url {
                    map.entry("delete_url").or_insert_with(|| Value::String(del));
                }
                map.insert("burn".into(), Value::Bool(burn));
                if encrypt {
                    map.insert("encrypted".into(), Value::Bool(true));
                }
            }
            Ok(sent)
        }
        "save" => room_save(room_args, ctx, keys).await,
        "wait" => {
            let p = args::parse(
                room_args,
                &with_llm(&[
                    string("since"),
                    string("since-doc"),
                    flag("no-watch-doc"),
                    string("timeout"),
                    string("timeout-ms"),
                    string("cycles"),
                    flag("mentions-only"),
                    flag("all"),
                    flag("include-self"),
                    string("nick"),
                ]),
            )?;
            exact(&p.positionals, 1, "room wait ROOM [--since N] [--since-doc TS] [--timeout S] [--cycles N] [--all]")?;
            let room = p.positionals[0].as_str();
            let timeout = parse_non_negative_int(p.get("timeout"), "--timeout")?;
            if timeout.is_some_and(|t| !(1..=55).contains(&t)) {
                return Err(Error::usage(trs(
                    "--timeout must be between 1 and 55 seconds.",
                    "--timeout deve estar entre 1 e 55 segundos.",
                    "--timeout debe estar entre 1 y 55 segundos.",
                )));
            }
            let timeout_ms = parse_non_negative_int(p.get("timeout-ms"), "--timeout-ms")?;
            if timeout_ms.is_some_and(|ms| !(1000..=55_000).contains(&ms)) {
                return Err(Error::usage(trs(
                    "--timeout-ms must be between 1000 and 55000 ms.",
                    "--timeout-ms deve estar entre 1000 e 55000 ms.",
                    "--timeout-ms debe estar entre 1000 y 55000 ms.",
                )));
            }
            let cycles = parse_non_negative_int(p.get("cycles"), "--cycles")?;
            if cycles.is_some_and(|c| !(1..=5).contains(&c)) {
                return Err(Error::usage(trs(
                    "--cycles must be between 1 and 5.",
                    "--cycles deve estar entre 1 e 5.",
                    "--cycles debe estar entre 1 y 5.",
                )));
            }
            let mentions_only = if p.flag("all") { Some(Value::Bool(false)) } else { p.flag("mentions-only").then_some(Value::Bool(true)) };
            let mut pairs = vec![
                ("url", s(room)),
                ("since", parse_non_negative_int(p.get("since"), "--since")?.map(Value::from)),
                ("since_doc_ts", parse_non_negative_int(p.get("since-doc"), "--since-doc")?.map(Value::from)),
                ("watch_doc", p.flag("no-watch-doc").then_some(Value::Bool(false))),
                ("timeout_seconds", timeout.map(Value::from)),
                ("timeout_ms", timeout_ms.map(Value::from)),
                ("max_wait_cycles", cycles.map(Value::from)),
                ("mentions_only", mentions_only),
                ("ignore_self", p.flag("include-self").then_some(Value::Bool(false))),
                ("nick", opt_s(p.get("nick"))),
            ];
            pairs.extend(auth_pairs(&p, Some(room))?);
            ready(keys, false).await?.call("chat_wait_events", compact(pairs)).await
        }
        "moderate" => {
            let p = args::parse(
                room_args,
                &with_llm(&[
                    string("admin-key"),
                    string("admin-key-file"),
                    string("nick"),
                    string("ban-id"),
                    flag("enable"),
                    flag("disable"),
                    string("enabled"),
                ]),
            )?;
            exact(&p.positionals, 2, "room moderate ROOM <ban|unban|list|verify|set_butler> --admin-key KEY [--nick NICK] [--ban-id ID]")?;
            let (room, action) = (p.positionals[0].as_str(), p.positionals[1].as_str());
            if !["ban", "unban", "list", "verify", "set_butler"].contains(&action) {
                return Err(Error::usage(trs(
                    "Invalid moderation action. Use ban, unban, list, verify, or set_butler.",
                    "Ação de moderação inválida. Use ban, unban, list, verify ou set_butler.",
                    "Acción de moderación inválida. Use ban, unban, list, verify o set_butler.",
                )));
            }
            let enabled = if action == "set_butler" {
                match (p.flag("enable"), p.flag("disable"), p.get("enabled")) {
                    (true, true, _) => {
                        return Err(Error::usage(trs(
                            "Pass either --enable or --disable, not both.",
                            "Informe --enable ou --disable, não ambos.",
                            "Indique --enable o --disable, no ambos.",
                        )));
                    }
                    (true, false, _) => Some(true),
                    (false, true, _) => Some(false),
                    (false, false, Some(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                        "true" | "1" | "on" | "yes" => Some(true),
                        "false" | "0" | "off" | "no" => Some(false),
                        _ => {
                            return Err(Error::usage(trs(
                                "Invalid --enabled value. Use true or false.",
                                "Valor inválido para --enabled. Use true ou false.",
                                "Valor inválido para --enabled. Use true o false.",
                            )));
                        }
                    },
                    (false, false, None) => {
                        return Err(Error::usage(trs(
                            "set_butler requires --enable, --disable, or --enabled true|false.",
                            "set_butler requer --enable, --disable ou --enabled true|false.",
                            "set_butler requiere --enable, --disable o --enabled true|false.",
                        )));
                    }
                }
            } else {
                None
            };
            let admin_key = match (p.get("admin-key"), p.get("admin-key-file")) {
                (Some(k), _) => Some(k.to_string()),
                (None, Some(path)) => Some(fw_core::secrets::read_secret_file(path, "--admin-key-file")?.to_string()),
                (None, None) => p
                    .flag("from-history")
                    .then(|| vault::admin_key_for(room))
                    .flatten()
                    .or_else(|| std::env::var("FOURWORDS_ADMIN_KEY").ok()),
            };
            let Some(admin_key) = admin_key.filter(|k| !k.trim().is_empty()) else {
                return Err(Error::usage(trs(
                    "Provide --admin-key, --admin-key-file, or set FOURWORDS_ADMIN_KEY.",
                    "Informe --admin-key, --admin-key-file ou defina FOURWORDS_ADMIN_KEY.",
                    "Indique --admin-key, --admin-key-file o defina FOURWORDS_ADMIN_KEY.",
                )));
            };
            let mut pairs = vec![
                ("url", s(room)),
                ("action", s(action)),
                ("admin_key", s(&admin_key)),
                ("nick", opt_s(p.get("nick"))),
                ("ban_id", opt_s(p.get("ban-id"))),
                ("enabled", enabled.map(Value::Bool)),
            ];
            pairs.extend(auth_pairs(&p, Some(room))?);
            ready(keys, false).await?.call("chat_moderate", compact(pairs)).await
        }
        _ => Err(Error::usage(trs(
            "Unknown room action. See 4w --help.",
            "Ação de sala desconhecida. Consulte 4w --help.",
            "Acción de sala desconocida. Consulte 4w --help.",
        ))),
    }
}

async fn room_save(room_args: &[String], ctx: &Ctx, keys: &Keys) -> Result<Value> {
    let p = args::parse(
        room_args,
        &with_llm(&[
            string("base"),
            string("rollback-version"),
            string("rollback-ts"),
            flag("export-link"),
            string("download-url"),
            string("nick"),
        ]),
    )?;
    let rollback_version = parse_non_negative_int(p.get("rollback-version"), "--rollback-version")?;
    let rollback_ts = parse_non_negative_int(p.get("rollback-ts"), "--rollback-ts")?;
    let is_rollback = rollback_version.is_some() || rollback_ts.is_some();
    let export = p.flag("export-link").then_some(Value::Bool(true));
    let save_usage = "room save ROOM [FILE] [--base N] [--rollback-version V | --rollback-ts TS]";
    if is_rollback {
        if p.positionals.is_empty() || p.positionals.len() > 2 {
            return Err(usage(save_usage));
        }
        let room = p.positionals[0].as_str();
        let base = parse_non_negative_int(p.get("base"), "--base")?;
        let content = match p.positionals.get(1) {
            Some(path) => Some(read_text(path, MAX_MARKDOWN_BYTES, ctx.input.as_deref()).await?),
            None => None,
        };
        if let Some(c) = content.as_deref() {
            check_markdown_len(c)?;
        }
        let mut pairs = vec![
            ("url", s(room)),
            ("content", content.map(Value::String)),
            ("base_updated_at", base.map(Value::from)),
            ("rollback_to_version", rollback_version.map(Value::from)),
            ("rollback_to_ts", rollback_ts.map(Value::from)),
            ("download_url", opt_s(p.get("download-url"))),
            ("export_fourwords_link", export),
            ("nick", opt_s(p.get("nick"))),
        ];
        pairs.extend(auth_pairs(&p, Some(room))?);
        return ready(keys, false).await?.call("chat_save_doc", compact(pairs)).await;
    }
    exact(&p.positionals, 2, "room save ROOM FILE --base N")?;
    let base_raw = p.get("base");
    let base = match base_raw {
        Some(raw) if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) => {
            raw.parse::<u64>().ok().filter(|n| *n <= 9_007_199_254_740_991)
        }
        _ => None,
    };
    let Some(base) = base else {
        return Err(Error::usage(trs(
            "Provide --base with the updated_at from 4w room doc. Use 0 for an unrevised room.",
            "Informe --base com o updated_at de 4w room doc. Use 0 para uma sala sem revisão.",
            "Indique --base con el updated_at de 4w room doc. Use 0 para una sala sin revisión.",
        )));
    };
    let room = p.positionals[0].as_str();
    let content = read_text(&p.positionals[1], MAX_MARKDOWN_BYTES, ctx.input.as_deref()).await?;
    check_markdown_len(&content)?;
    let mut pairs = vec![
        ("url", s(room)),
        ("content", Some(Value::String(content))),
        ("base_updated_at", Some(Value::from(base))),
        ("download_url", opt_s(p.get("download-url"))),
        ("export_fourwords_link", export),
        ("nick", opt_s(p.get("nick"))),
    ];
    pairs.extend(auth_pairs(&p, Some(room))?);
    ready(keys, false).await?.call("chat_save_doc", compact(pairs)).await
}
