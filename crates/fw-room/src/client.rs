//! Typed calls to the room tools. Cheap to clone; every clone shares the MCP session.

use crate::model::{Doc, Participant};
use fw_core::http::{self, JsonReply};
use fw_core::lang;
use fw_core::mcp::Mcp;
use fw_core::sanitize::clean_line;
use fw_core::url::{Url, is_loopback, normalize_target};
use fw_core::{Error, ErrorKind, Result};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WEB_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub(crate) enum WebProbe {
    Ready(Url, Doc),
    Unsupported,
    Retry(String),
}

#[derive(Debug, Clone, Default)]
pub struct Auth {
    pub llm_key: Option<String>,
    pub llm_name: Option<String>,
    pub tagid: Option<String>,
}

#[derive(Clone)]
pub struct RoomClient {
    mcp: Mcp,
    room: String,
    auth: Auth,
    nick: Arc<Mutex<Option<String>>>,
    /// Nickname forced by the user (`--nick`); the server-assigned one never replaces it.
    fixed_nick: Option<String>,
    /// Optional canonical `https://host/chat/<hash>` URL returned by `chat_create` or cached in the vault.
    web_hint: Option<String>,
    /// Verified room web base URL (`https://host/chat/<hash>`); `Some` switches human calls off MCP.
    web_base: Arc<Mutex<Option<Url>>>,
}

#[derive(Debug, Clone)]
pub struct Sent {
    pub seq: u64,
    pub nick: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SaveOutcome {
    Saved { doc: Doc, additions: u64, deletions: u64, export_url: Option<String> },
    Conflict { current_content: String, current_updated_at: u64 },
}

impl RoomClient {
    pub fn new(mcp: Mcp, room: impl Into<String>, auth: Auth) -> Self {
        Self {
            mcp,
            room: room.into(),
            auth,
            nick: Arc::new(Mutex::new(None)),
            fixed_nick: None,
            web_hint: None,
            web_base: Arc::new(Mutex::new(None)),
        }
    }

    /// Always send this nickname on calls that accept one.
    pub fn with_fixed_nick(mut self, nick: Option<String>) -> Self {
        self.fixed_nick = nick.filter(|n| !n.is_empty());
        self
    }

    /// Hints the canonical `/chat/<hash>` URL returned by `chat_create` or saved in the vault.
    pub fn with_web_url(mut self, url: Option<String>) -> Self {
        self.web_hint = url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
        self
    }

    pub fn can_use_web(&self) -> bool {
        self.auth.llm_key.is_none() && self.fixed_nick.is_none()
    }

    pub fn is_web(&self) -> bool {
        self.web_base.lock().ok().is_some_and(|g| g.is_some())
    }

    pub fn web_base(&self) -> Option<Url> {
        self.web_base.lock().ok().and_then(|g| g.clone())
    }

    pub fn room(&self) -> &str {
        &self.room
    }

    pub fn mcp(&self) -> &Mcp {
        &self.mcp
    }

    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    pub fn nick(&self) -> Option<String> {
        self.fixed_nick.clone().or_else(|| self.nick.lock().ok().and_then(|n| n.clone()))
    }

    pub fn set_nick(&self, nick: &str) {
        if self.fixed_nick.is_some() {
            return;
        }
        if let Ok(mut slot) = self.nick.lock() {
            *slot = (!nick.is_empty()).then(|| nick.to_string());
        }
    }

    fn same_origin_chat_url(&self, raw: &str) -> Option<Url> {
        let endpoint = self.mcp.endpoint();
        let mut url = Url::parse(raw.trim()).or_else(|_| endpoint.join(raw.trim())).ok()?;
        let safe = url.scheme() == "https" || (is_loopback(&url) && url.scheme() == "http");
        if !safe || url.origin() != endpoint.origin() || !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let trimmed = url.path().trim_end_matches('/');
        let base_path = trimmed.strip_suffix("/events").unwrap_or(trimmed).trim_end_matches('/').to_string();
        let hash = base_path.strip_prefix("/chat/")?;
        if hash.is_empty() || hash.contains('/') {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
        url.set_path(&base_path);
        Some(url)
    }

    fn web_url(base: &Url, suffix: &str) -> Result<Url> {
        Url::parse(&format!("{}{}", base.as_str().trim_end_matches('/'), suffix)).map_err(|e| Error::other(e.to_string()))
    }

    fn web_headers(&self, admin_key: Option<&str>) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(bearer) = self.mcp.bearer() {
            out.push(("Authorization", bearer));
        }
        if let Some(key) = admin_key.map(str::trim).filter(|k| !k.is_empty()) {
            out.push(("x-chat-admin-key", key.to_string()));
        }
        out
    }

    async fn web_call(&self, method: &str, url: Url, body: Option<&Value>, admin_key: Option<&str>) -> Result<JsonReply> {
        let owned = self.web_headers(admin_key);
        let refs: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
        http::json_call(method, url, body, &refs, WEB_TIMEOUT).await
    }

    fn web_error(reply: &JsonReply, context: &str) -> Error {
        let server_msg = reply.body.get("error").and_then(Value::as_str).map(clean_line).filter(|m| !m.is_empty());
        let code = reply.body.get("code").and_then(Value::as_str).unwrap_or("");
        let permanent_http = matches!(reply.status, 404 | 410) || (reply.status == 403 && matches!(code, "" | "banned" | "room_deleted"));
        if permanent_http || (!(200..300).contains(&reply.status) && server_msg.is_none()) {
            return Error::new(
                ErrorKind::Http(reply.status),
                server_msg.unwrap_or_else(|| format!("room {context} returned HTTP {}", reply.status)),
            );
        }
        Error::new(ErrorKind::Rejected, server_msg.unwrap_or_else(|| format!("room rejected {context}")))
    }

    fn check_web_ok(reply: JsonReply, context: &str) -> Result<Value> {
        if !(200..300).contains(&reply.status) || reply.body.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(Self::web_error(&reply, context));
        }
        Ok(reply.body)
    }

    pub(crate) async fn probe_web(&self) -> WebProbe {
        if !self.can_use_web() {
            return WebProbe::Unsupported;
        }
        let candidate = if let Some(hint) = self.web_hint.as_deref().and_then(|h| self.same_origin_chat_url(h)) {
            hint
        } else {
            let Ok((url, _)) = normalize_target(&self.room, self.mcp.endpoint()) else {
                return WebProbe::Unsupported;
            };
            if url.origin() != self.mcp.endpoint().origin() {
                return WebProbe::Unsupported;
            }
            if let Some(chat) = self.same_origin_chat_url(url.as_str()) {
                chat
            } else {
                let owned = self.web_headers(None);
                let refs: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
                let reply = match http::json_call("HEAD", url, None, &refs, Duration::from_secs(10)).await {
                    Ok(r) => r,
                    Err(e) => return WebProbe::Retry(e.to_string()),
                };
                if (301..=308).contains(&reply.status)
                    && let Some(resolved) = reply.location.as_deref().and_then(|l| self.same_origin_chat_url(l))
                {
                    resolved
                } else {
                    return WebProbe::Unsupported;
                }
            }
        };
        let Ok(doc_url) = Self::web_url(&candidate, "/doc") else {
            return WebProbe::Unsupported;
        };
        let owned = self.web_headers(None);
        let refs: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
        match http::json_call("GET", doc_url, None, &refs, Duration::from_secs(10)).await {
            Ok(reply) if reply.status == 200 && reply.body.get("content").and_then(Value::as_str).is_some() => {
                if let Ok(mut slot) = self.web_base.lock() {
                    *slot = Some(candidate.clone());
                }
                WebProbe::Ready(candidate, Doc::from_value(&reply.body))
            }
            Ok(_) => WebProbe::Unsupported,
            Err(e) => WebProbe::Retry(e.to_string()),
        }
    }

    fn base(&self, with_nick: bool) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("url".into(), Value::String(self.room.clone()));
        if let Some(key) = &self.auth.llm_key {
            map.insert("llm_key".into(), Value::String(key.clone()));
        }
        if let Some(name) = &self.auth.llm_name {
            map.insert("llm_name".into(), Value::String(name.clone()));
        }
        if let Some(tagid) = &self.auth.tagid {
            map.insert("tagid".into(), Value::String(tagid.clone()));
        }
        if with_nick && let Some(nick) = self.nick() {
            map.insert("nick".into(), Value::String(nick));
        }
        map
    }

    fn with(&self, with_nick: bool, extra: Vec<(&str, Value)>) -> Value {
        let mut map = self.base(with_nick);
        for (k, v) in extra {
            map.insert(k.to_string(), v);
        }
        Value::Object(map)
    }

    pub async fn join(&self) -> Result<Value> {
        self.mcp.call("chat_join", self.with(false, vec![])).await
    }

    pub async fn messages(&self, since: u64) -> Result<Value> {
        if let Some(base) = self.web_base() {
            let reply = self.web_call("GET", Self::web_url(&base, &format!("/messages?since={since}"))?, None, None).await?;
            return Self::check_web_ok(reply, "messages");
        }
        self.mcp.call("chat_messages", self.with(true, vec![("since", json!(since))])).await
    }

    pub async fn wait(&self, since: u64, since_doc: u64, timeout_secs: u64) -> Result<Value> {
        self.wait_with_options(since, since_doc, timeout_secs, false).await
    }

    pub async fn wait_with_options(&self, since: u64, since_doc: u64, timeout_secs: u64, mentions_only: bool) -> Result<Value> {
        let mut extra = vec![("since", json!(since)), ("timeout_seconds", json!(timeout_secs)), ("mentions_only", json!(mentions_only))];
        if since_doc > 0 {
            extra.push(("since_doc_ts", json!(since_doc)));
        }
        self.mcp.call("chat_wait_events", self.with(true, extra)).await
    }

    pub async fn participants(&self) -> Result<Vec<Participant>> {
        if let Some(base) = self.web_base() {
            let reply = self.web_call("GET", Self::web_url(&base, "/participants")?, None, None).await?;
            let body = Self::check_web_ok(reply, "participants")?;
            return Ok(Participant::list_from(body.get("participants")).unwrap_or_default());
        }
        let out = self.mcp.call("chat_participants", self.with(false, vec![])).await?;
        Ok(Participant::list_from(out.get("participants")).unwrap_or_default())
    }

    pub async fn send(&self, text: &str) -> Result<Sent> {
        if let Some(base) = self.web_base() {
            let payload = json!({ "text": text, "lang": lang::resolve().api_code() });
            let reply = self.web_call("POST", Self::web_url(&base, "/send")?, Some(&payload), None).await?;
            let out = Self::check_web_ok(reply, "send")?;
            let nick = out.get("nick").and_then(Value::as_str).map(clean_line).filter(|n| !n.is_empty());
            if let Some(n) = nick.as_deref() {
                self.set_nick(n);
            }
            return Ok(Sent { seq: out.get("seq").and_then(Value::as_u64).unwrap_or(0), nick });
        }
        let out = self.mcp.call("chat_send", self.with(true, vec![("text", json!(text))])).await?;
        Ok(Sent { seq: out.get("seq").and_then(Value::as_u64).unwrap_or(0), nick: out.get("nick").and_then(Value::as_str).map(clean_line) })
    }

    /// Uploads up to 24 MiB inline (base64) and posts the link in the chat.
    pub async fn send_file(&self, filename: &str, bytes: &[u8], text: Option<&str>, burn: bool) -> Result<Value> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        if self.web_base().is_some() {
            let uploaded = self
                .mcp
                .call(
                    "upload_file",
                    json!({
                        "filename": filename,
                        "content_base64": b64,
                        "burn": burn,
                    }),
                )
                .await?;
            let file_url = uploaded
                .get("fourwords_url")
                .or_else(|| uploaded.get("url"))
                .and_then(Value::as_str)
                .ok_or_else(|| Error::protocol("upload returned no link"))?
                .to_string();
            let delete_url = uploaded.get("delete_url").or_else(|| uploaded.get("deleteUrl")).and_then(Value::as_str).map(str::to_string);
            let sent =
                self.send_file_link(text.filter(|t| !t.is_empty()).unwrap_or(filename), &file_url, filename, delete_url.as_deref()).await?;
            return Ok(json!({ "sent": true, "seq": sent.seq, "file_url": file_url }));
        }
        let mut extra = vec![("filename", json!(filename)), ("content_base64", json!(b64)), ("burn", json!(burn))];
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            extra.push(("text", json!(text)));
        }
        self.mcp.call("chat_send_file", self.with(true, extra)).await
    }

    /// Posts a message that references an already uploaded file (streaming uploads > 24 MiB).
    pub async fn send_file_link(&self, text: &str, file_url: &str, filename: &str, delete_url: Option<&str>) -> Result<Sent> {
        if let Some(base) = self.web_base() {
            let mut file_obj = Map::new();
            file_obj.insert("url".into(), json!(file_url));
            file_obj.insert("name".into(), json!(filename));
            file_obj.insert("format".into(), json!(file_format_badge(filename)));
            if let Some(d) = delete_url.filter(|s| !s.is_empty()) {
                file_obj.insert("deleteUrl".into(), json!(d));
            }
            let payload = json!({
                "text": text,
                "file": Value::Object(file_obj),
                "lang": lang::resolve().api_code(),
            });
            let reply = self.web_call("POST", Self::web_url(&base, "/send")?, Some(&payload), None).await?;
            let out = Self::check_web_ok(reply, "send")?;
            let nick = out.get("nick").and_then(Value::as_str).map(clean_line).filter(|n| !n.is_empty());
            if let Some(n) = nick.as_deref() {
                self.set_nick(n);
            }
            return Ok(Sent { seq: out.get("seq").and_then(Value::as_u64).unwrap_or(0), nick });
        }
        let mut extra = vec![("text", json!(text)), ("file_url", json!(file_url)), ("filename", json!(filename))];
        if let Some(d) = delete_url {
            extra.push(("delete_url", json!(d)));
        }
        let out = self.mcp.call("chat_send", self.with(true, extra)).await?;
        Ok(Sent { seq: out.get("seq").and_then(Value::as_u64).unwrap_or(0), nick: None })
    }

    pub async fn get_doc(&self) -> Result<Doc> {
        if let Some(base) = self.web_base() {
            let reply = self.web_call("GET", Self::web_url(&base, "/doc")?, None, None).await?;
            let out = Self::check_web_ok(reply, "doc")?;
            return Ok(Doc::from_value(&out));
        }
        let out = self.mcp.call("chat_get_doc", self.with(false, vec![])).await?;
        Ok(Doc::from_value(&out))
    }

    /// Saves Markdown with optimistic concurrency. A conflict is data, not an error.
    pub async fn save_doc(&self, content: &str, base_updated_at: u64, export_link: bool) -> Result<SaveOutcome> {
        if let Some(base) = self.web_base() {
            let mut payload = Map::new();
            payload.insert("content".into(), json!(content));
            payload.insert("base_updated_at".into(), json!(base_updated_at));
            if export_link {
                use base64::Engine;
                let uploaded = self
                    .mcp
                    .call(
                        "upload_file",
                        json!({
                            "filename": "document.md",
                            "content_base64": base64::engine::general_purpose::STANDARD.encode(content.as_bytes()),
                            "content_type": "text/markdown;charset=utf-8",
                            "burn": false,
                        }),
                    )
                    .await?;
                if let Some(u) = uploaded.get("fourwords_url").or_else(|| uploaded.get("url")).and_then(Value::as_str) {
                    payload.insert("url".into(), json!(u));
                }
            }
            let reply = self.web_call("POST", Self::web_url(&base, "/doc")?, Some(&Value::Object(payload)), None).await?;
            return Self::web_doc_outcome(reply, "save doc");
        }
        let mut extra = vec![("content", json!(content)), ("base_updated_at", json!(base_updated_at))];
        if export_link {
            extra.push(("export_fourwords_link", json!(true)));
        }
        let out = self.mcp.call_allow_conflict("chat_save_doc", self.with(true, extra)).await?;
        Ok(Self::outcome(&out))
    }

    /// Restores a previous revision as a new, non-destructive edit.
    pub async fn rollback(&self, version: u64) -> Result<SaveOutcome> {
        if let Some(base) = self.web_base() {
            let doc = self.get_doc().await?;
            let Some(rev) = doc.history.iter().find(|r| r.version == version) else {
                return Err(Error::usage(format!("Revision v{version} not found.")));
            };
            let payload = json!({
                "content": rev.content,
                "rollback_from": version,
                "rollback_to_version": version,
                "rollback_to_ts": rev.ts,
                "base_updated_at": doc.updated_at,
            });
            let reply = self.web_call("POST", Self::web_url(&base, "/doc")?, Some(&payload), None).await?;
            return Self::web_doc_outcome(reply, "rollback doc");
        }
        let out = self.mcp.call_allow_conflict("chat_save_doc", self.with(true, vec![("rollback_to_version", json!(version))])).await?;
        Ok(Self::outcome(&out))
    }

    fn web_doc_outcome(reply: JsonReply, context: &str) -> Result<SaveOutcome> {
        let is_conflict = reply.status == 409 || reply.body.get("conflict").is_some_and(|c| !matches!(c, Value::Null | Value::Bool(false)));
        if is_conflict {
            return Ok(Self::outcome(&reply.body));
        }
        let body = Self::check_web_ok(reply, context)?;
        Ok(Self::outcome(&body))
    }

    fn outcome(out: &Value) -> SaveOutcome {
        if out.get("conflict").is_some_and(|c| !matches!(c, Value::Null | Value::Bool(false))) {
            return SaveOutcome::Conflict {
                current_content: fw_core::sanitize::doc_safe(out.get("current_content").and_then(Value::as_str).unwrap_or("")),
                current_updated_at: out.get("current_updated_at").and_then(Value::as_u64).unwrap_or(0),
            };
        }
        let mut doc = Doc::from_value(out);
        if doc.updated_at == 0 {
            doc.updated_at = out.get("doc_updated_at").and_then(Value::as_u64).unwrap_or(0);
        }
        SaveOutcome::Saved {
            doc,
            additions: out.get("additions").and_then(Value::as_u64).unwrap_or(0),
            deletions: out.get("deletions").and_then(Value::as_u64).unwrap_or(0),
            export_url: out
                .get("download_url")
                .or_else(|| out.get("url"))
                .or_else(|| out.pointer("/history/0/url"))
                .and_then(Value::as_str)
                .map(clean_line),
        }
    }

    pub async fn roll_nick(&self) -> Result<String> {
        if let Some(base) = self.web_base() {
            let reply = self.web_call("POST", Self::web_url(&base, "/nick")?, Some(&json!({ "action": "roll" })), None).await?;
            let out = Self::check_web_ok(reply, "nick")?;
            let nick = out.get("nick").and_then(Value::as_str).map(clean_line).ok_or_else(|| Error::protocol("nick returned no nick"))?;
            self.set_nick(&nick);
            return Ok(nick);
        }
        let out = self.mcp.call("chat_roll_nick", self.with(false, vec![])).await?;
        let nick =
            out.get("nick").and_then(Value::as_str).map(clean_line).ok_or_else(|| Error::protocol("chat_roll_nick returned no nick"))?;
        self.set_nick(&nick);
        Ok(nick)
    }

    pub async fn set_tag(&self, tag: &str) -> Result<String> {
        let Some(base) = self.web_base() else {
            return Err(Error::other("set_tag requires web room mode"));
        };
        let reply = self.web_call("POST", Self::web_url(&base, "/nick")?, Some(&json!({ "action": "set_tag", "tag": tag })), None).await?;
        let out = Self::check_web_ok(reply, "nick")?;
        let nick = out.get("nick").and_then(Value::as_str).map(clean_line).ok_or_else(|| Error::protocol("set_tag returned no nick"))?;
        self.set_nick(&nick);
        Ok(nick)
    }

    /// `action`: `ban` | `unban` | `list` | `verify`.
    pub async fn moderate(&self, admin_key: &str, action: &str, nick: Option<&str>, ban_id: Option<&str>) -> Result<Value> {
        if let Some(base) = self.web_base() {
            let mut body = Map::new();
            body.insert("action".into(), json!(action));
            if let Some(n) = nick {
                body.insert("nick".into(), json!(n));
            }
            if let Some(b) = ban_id {
                body.insert("ban_id".into(), json!(b));
            }
            let reply = self.web_call("POST", Self::web_url(&base, "/moderate")?, Some(&Value::Object(body)), Some(admin_key)).await?;
            return Self::check_web_ok(reply, "moderate");
        }
        let mut extra = vec![("action", json!(action)), ("admin_key", json!(admin_key))];
        if let Some(n) = nick {
            extra.push(("nick", json!(n)));
        }
        if let Some(b) = ban_id {
            extra.push(("ban_id", json!(b)));
        }
        self.mcp.call("chat_moderate", self.with(false, extra)).await
    }

    /// Enables or disables the native `@butler` room assistant (`set_butler`).
    pub async fn set_butler(&self, admin_key: &str, enabled: bool) -> Result<Value> {
        if let Some(base) = self.web_base() {
            let body = json!({ "action": "set_butler", "enabled": enabled });
            let reply = self.web_call("POST", Self::web_url(&base, "/moderate")?, Some(&body), Some(admin_key)).await?;
            return Self::check_web_ok(reply, "moderate");
        }
        self.mcp
            .call(
                "chat_moderate",
                self.with(false, vec![("action", json!("set_butler")), ("admin_key", json!(admin_key)), ("enabled", json!(enabled))]),
            )
            .await
    }

    /// Registers an LLM agent in this room (`chat_register_llm`).
    pub async fn register_llm(&self, llm_key: &str, llm_name: Option<&str>, tagid: Option<&str>) -> Result<Value> {
        let mut map = Map::new();
        map.insert("url".into(), Value::String(self.room.clone()));
        map.insert("llm_key".into(), Value::String(llm_key.to_string()));
        if let Some(name) = llm_name.map(str::trim).filter(|s| !s.is_empty()) {
            map.insert("llm_name".into(), Value::String(name.to_string()));
        }
        if let Some(tag) = tagid.map(str::trim).filter(|s| !s.is_empty()) {
            map.insert("tagid".into(), Value::String(tag.to_string()));
        }
        self.mcp.call("chat_register_llm", Value::Object(map)).await
    }

    /// Creates a room. Returns the raw `chat_create` payload (links and secret keys included).
    pub async fn create(mcp: &Mcp, markdown: Option<&str>, message: Option<&str>, llm_name: Option<&str>) -> Result<Value> {
        let mut args = Map::new();
        if let Some(m) = markdown {
            args.insert("initial_markdown".into(), json!(m));
        }
        if let Some(m) = message {
            args.insert("initial_message".into(), json!(m));
        }
        if let Some(n) = llm_name {
            args.insert("llm_name".into(), json!(n));
        }
        mcp.call("chat_create", Value::Object(args)).await
    }
}

fn file_format_badge(filename: &str) -> String {
    if let Some((_, ext)) = filename.rsplit_once('.') {
        let trimmed = ext.trim();
        if !trimmed.is_empty() && trimmed.len() <= 10 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return trimmed.to_ascii_uppercase();
        }
    }
    "FILE".to_string()
}
