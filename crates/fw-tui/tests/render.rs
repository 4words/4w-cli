//! Rendering smoke/behavior tests on a `TestBackend`: no panics at any size, key content present.

use fw_core::Lang;
use fw_core::mcp::Mcp;
use fw_room::{Auth, Conn, Doc, Event, Message, Participant, Role, RoomClient, RoomInfo, Transport};
use fw_tui::app::{App, AppConfig, Cmd, Modal};
use fw_tui::theme::{Theme, ThemeName};
use fw_tui::ui;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn app() -> App {
    let mcp = Mcp::with_endpoint("http://127.0.0.1:1/mcp".parse().unwrap(), None).unwrap();
    let client = RoomClient::new(mcp, "lua-gato-sol-rio-123456789", Auth::default());
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(
        client,
        tx,
        AppConfig { owner_admin_key: Some("fwadm_00ff".into()), llm_key: None, llm_prompt: None, mouse: true, persist_settings: false },
    );
    app.set_lang(Lang::En); // never depend on the language saved on the developer machine
    let human = |n: &str| Participant {
        nick: n.into(),
        role: Role::Human,
        via: vec!["sse".into()],
        model: None,
        tagid: None,
        native: false,
        status: None,
        status_detail: None,
        status_since: None,
    };
    let agent = Participant {
        nick: "bia".into(),
        role: Role::Llm,
        via: vec![],
        model: Some("claude".into()),
        tagid: None,
        native: false,
        status: Some("working".into()),
        status_detail: Some("sending_reply".into()),
        status_since: None,
    };
    app.on_engine_event(Event::Ready(RoomInfo {
        room: "r".into(),
        nick: "eu-1".into(),
        link: Some("https://4words.example/lua-gato-sol-rio-123456789".into()),
        ..Default::default()
    }));
    app.on_engine_event(Event::Presence(vec![human("eu-1"), human("ana"), agent]));
    let msg = |seq: u64, nick: &str, text: &str, ts: u64| Message {
        seq,
        nick: nick.into(),
        ts,
        role: Role::Human,
        native_assistant: false,
        mentions: vec![],
        text: text.into(),
        file_url: None,
        filename: None,
    };
    let now = fw_core::config::now_ms();
    app.on_engine_event(Event::Messages {
        messages: vec![
            msg(
                1,
                "ana",
                "oi pessoal, tudo bem? esta mensagem é longa o bastante para quebrar em várias linhas dentro do painel de conversa",
                now - 90_000_000,
            ),
            msg(2, "ana", "@eu-1 ficou ótimo", now - 1000),
            Message {
                seq: 3,
                nick: "bia".into(),
                ts: now,
                role: Role::Llm,
                native_assistant: false,
                mentions: vec![],
                text: "tabela:\tcom tab e emoji 🌊 日本語".into(),
                file_url: Some("https://4words.example/arq-aaa-bbb-ccc-123456789".into()),
                filename: Some("relatorio.pdf".into()),
            },
        ],
        mentioned_me: false,
    });
    let doc = Doc {
        content: "# Plano\n\n- [x] a\n- [ ] b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n```\ncode\n```\n".into(),
        version: 2,
        updated_at: 7,
        editor: Some("ana".into()),
        history: vec![],
    };
    app.on_engine_event(Event::Doc { doc, initial: true, additions: 0, deletions: 0 });
    app.on_engine_event(Event::Conn(Conn::Live(Transport::Sse)));
    app
}

fn render(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui::draw(f, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol().to_string()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn never_panics_at_any_size_language_theme_or_modal() {
    let cmds = [
        Cmd::Help,
        Cmd::Palette,
        Cmd::Share,
        Cmd::History,
        Cmd::SendFile,
        Cmd::Files,
        Cmd::Moderation,
        Cmd::Search,
        Cmd::RegisterLlm,
        Cmd::ToggleMentions,
    ];
    for lang in Lang::ALL {
        for theme in [ThemeName::Dark, ThemeName::Light, ThemeName::HighContrast, ThemeName::Mono] {
            for unicode in [true, false] {
                for (w, h) in [
                    (10, 4),
                    (26, 8),
                    (30, 10),
                    (49, 14),
                    (60, 20),
                    (79, 24),
                    (80, 24),
                    (100, 30),
                    (119, 30),
                    (120, 40),
                    (160, 50),
                    (250, 60),
                ] {
                    let mut app = app();
                    app.set_lang(lang);
                    app.theme = Theme::new(theme, unicode);
                    render(&mut app, w, h);
                    for cmd in cmds {
                        app.run_cmd(cmd);
                        render(&mut app, w, h);
                        app.modals.clear();
                    }
                }
            }
        }
    }
}

#[test]
fn wide_layout_shows_three_panes_with_agent_status_and_masks_secrets() {
    let mut app = app();
    app.on_engine_event(Event::Messages {
        messages: vec![Message {
            seq: 4,
            nick: "bia".into(),
            ts: fw_core::config::now_ms(),
            role: Role::Llm,
            native_assistant: false,
            mentions: vec![],
            text: "chave fwllm_abc123def".into(),
            file_url: None,
            filename: None,
        }],
        mentioned_me: false,
    });
    let screen = render(&mut app, 150, 36);
    assert!(screen.contains("People (3)") && screen.contains("Chat") && screen.contains("Document · rev 2 · ana"), "{screen}");
    assert!(screen.contains("◐ bia [AI] working"), "{screen}");
    assert!(screen.contains("[x] a") && screen.contains("│ 1 │") || screen.contains("1 │ 2"), "table rendered: {screen}");
    assert!(screen.contains("[hidden]") && !screen.contains("fwllm_abc123def"), "{screen}");
    assert!(screen.contains("[file] relatorio.pdf"), "{screen}");
    assert!(screen.contains("▌"), "mention marker: {screen}");
    app.reveal = true;
    app.chat_cache = None;
    assert!(render(&mut app, 150, 36).contains("fwllm_abc123def"));
}

#[test]
fn medium_layout_uses_a_people_strip_and_narrow_uses_tabs() {
    let mut app = app();
    let medium = render(&mut app, 100, 28);
    assert!(medium.contains("● eu-1 (you)") && medium.contains("Document"), "{medium}");
    let tabs = render(&mut app, 60, 20);
    assert!(tabs.contains(" Chat ") && tabs.contains(" People "), "{tabs}");
}

#[test]
fn terminal_control_characters_never_reach_the_buffer() {
    let mut app = app();
    app.on_engine_event(Event::Messages {
        messages: vec![Message {
            seq: 9,
            nick: "x\u{1b}[2J".into(),
            ts: 0,
            role: Role::Human,
            native_assistant: false,
            mentions: vec![],
            text: "a\u{1b}]0;pwn\u{7}b\u{202e}c".into(),
            file_url: None,
            filename: None,
        }],
        mentioned_me: false,
    });
    // ingest sanitization happens in fw-room's model; the reducer receives already-clean data in
    // production. Here we assert the renderer itself never emits raw ESC/BEL even if given them.
    let screen = render(&mut app, 120, 30);
    assert!(!screen.contains('\u{1b}') && !screen.contains('\u{7}'), "no raw control characters in cells");
}

#[tokio::test]
async fn modals_stack_and_close() {
    let mut app = app();
    app.run_cmd(Cmd::Help);
    app.run_cmd(Cmd::Palette);
    assert_eq!(app.modals.len(), 2);
    assert!(matches!(app.modals.last(), Some(Modal::Palette { .. })));
    let screen = render(&mut app, 100, 30);
    assert!(screen.contains("Commands"), "{screen}");
}

#[tokio::test]
async fn renders_butler_tagid_and_share_prompt_and_moderation_toggle() {
    let mcp = Mcp::with_endpoint("http://127.0.0.1:1/mcp".parse().unwrap(), None).unwrap();
    let client = RoomClient::new(mcp, "lua-gato-sol-rio-123456789", Auth::default());
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(
        client,
        tx,
        AppConfig {
            owner_admin_key: Some("fwadm_00ff".into()),
            llm_key: Some("fwllm_aabb".into()),
            llm_prompt: Some("Join with fwllm_aabb and tagid eng".into()),
            mouse: true,
            persist_settings: false,
        },
    );
    app.set_lang(Lang::En);
    app.on_engine_event(Event::Ready(RoomInfo {
        room: "lua-gato-sol-rio-123456789".into(),
        nick: "eu-1".into(),
        link: Some("https://4words.example/lua-gato-sol-rio-123456789".into()),
        ..Default::default()
    }));
    app.on_engine_event(Event::Presence(vec![
        Participant {
            nick: "eu-1".into(),
            role: Role::Human,
            via: vec!["sse".into()],
            model: None,
            tagid: None,
            native: false,
            status: None,
            status_detail: None,
            status_since: None,
        },
        Participant {
            nick: "codex".into(),
            role: Role::Llm,
            via: vec!["mcp".into()],
            model: Some("gpt".into()),
            tagid: Some("eng".into()),
            native: false,
            status: Some("idle".into()),
            status_detail: None,
            status_since: None,
        },
        Participant {
            nick: "butler".into(),
            role: Role::Llm,
            via: vec![],
            model: None,
            tagid: None,
            native: true,
            status: None,
            status_detail: None,
            status_since: None,
        },
    ]));
    let screen = render(&mut app, 150, 36);
    assert!(screen.contains("butler"), "{screen}");
    assert!(screen.contains("butler]") || screen.contains("[butler]"), "{screen}");
    assert!(screen.contains("eng"), "{screen}");

    app.run_cmd(Cmd::Share);
    let share_masked = render(&mut app, 120, 32);
    assert!(!share_masked.contains("fwllm_aabb"), "LLM prompt/key must stay masked: {share_masked}");
    app.reveal = true;
    let share_revealed = render(&mut app, 120, 32);
    assert!(share_revealed.contains("fwllm_aabb"), "LLM key/prompt must appear when revealed: {share_revealed}");

    app.modals.clear();
    app.run_cmd(Cmd::Moderation);
    let mod_screen = render(&mut app, 120, 32);
    assert!(mod_screen.contains("butler"), "Moderation modal should show @butler status: {mod_screen}");
}

#[tokio::test]
async fn renders_file_encryption_register_llm_masking_and_mentions_filter() {
    let mut app = app();

    // File prompt shows AES-256-GCM encrypt and slug language controls
    app.run_cmd(Cmd::SendFile);
    let file_screen = render(&mut app, 100, 30);
    assert!(file_screen.contains("Ctrl+E") && file_screen.contains("Ctrl+W"), "{file_screen}");

    // RegisterLlm modal masks key by default and reveals when toggled
    app.modals.clear();
    app.modals.push(Modal::RegisterLlm {
        key: fw_tui::app::LineInput::with("fwllm_secret_key"),
        name: fw_tui::app::LineInput::with("codex"),
        tagid: fw_tui::app::LineInput::with("eng"),
        focus: 0,
        reveal: false,
        error: None,
    });
    let reg_masked = render(&mut app, 100, 30);
    assert!(!reg_masked.contains("fwllm_secret_key") && reg_masked.contains("••••"), "{reg_masked}");
    if let Some(Modal::RegisterLlm { reveal, .. }) = app.modals.last_mut() {
        *reveal = true;
    }
    let reg_revealed = render(&mut app, 100, 30);
    assert!(reg_revealed.contains("fwllm_secret_key"), "{reg_revealed}");

    // ToggleMentions filters the chat pane to messages mentioning me and updates the header
    app.modals.clear();
    app.run_cmd(Cmd::ToggleMentions);
    let filtered = render(&mut app, 120, 30);
    assert!(filtered.contains("Chat [mentions]"), "{filtered}");
    assert!(filtered.contains("@eu-1 ficou ótimo"), "{filtered}");
    assert!(!filtered.contains("tabela:"), "{filtered}");
}

#[tokio::test]
async fn renders_butler_welcome_processing_status_and_structured_mentions_filter() {
    let mcp = Mcp::with_endpoint("http://127.0.0.1:1/mcp".parse().unwrap(), None).unwrap();
    let client = RoomClient::new(mcp, "lua-gato-sol-rio-123456789", Auth::default());
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app =
        App::new(client, tx, AppConfig { owner_admin_key: None, llm_key: None, llm_prompt: None, mouse: true, persist_settings: false });
    app.on_engine_event(Event::Ready(RoomInfo {
        room: "lua-gato-sol-rio-123456789".into(),
        nick: "eu-1".into(),
        link: Some("https://4words.example/lua-gato-sol-rio-123456789".into()),
        ..Default::default()
    }));
    let human = Participant {
        nick: "eu-1".into(),
        role: Role::Human,
        via: vec!["sse".into()],
        model: None,
        tagid: None,
        native: false,
        status: None,
        status_detail: None,
        status_since: None,
    };
    let butler = Participant {
        nick: "butler".into(),
        role: Role::Llm,
        via: vec!["system".into()],
        model: Some("butler".into()),
        tagid: None,
        native: true,
        status: Some("processing".into()),
        status_detail: Some("guard_check".into()),
        status_since: Some(100),
    };
    app.on_engine_event(Event::Presence(vec![human.clone(), butler]));

    // Welcome appears in EN, PT-BR, and ES (no "No messages yet" placeholder), and processing renders in the strip & People pane.
    app.set_lang(Lang::En);
    let en_wide = render(&mut app, 140, 34);
    assert!(en_wide.contains("butler [butler]"), "{en_wide}");
    assert!(
        en_wide.contains("proactive assistant")
            && en_wide.contains("Shared Document")
            && en_wide.contains("press F5")
            && en_wide.contains("(Share)")
            && en_wide.contains("LLM Prompt"),
        "{en_wide}"
    );
    assert!(!en_wide.contains("No messages yet"), "{en_wide}");
    assert!(en_wide.contains("◐ butler [butler] pro"), "{en_wide}");
    let en_med = render(&mut app, 100, 34);
    assert!(en_med.contains("◐ butler [butler] processing"), "{en_med}");

    app.set_lang(Lang::PtBr);
    let pt_med = render(&mut app, 100, 34);
    assert!(
        pt_med.contains("assistente proativo")
            && pt_med.contains("Documento Compartilhado")
            && pt_med.contains("pressione F5")
            && pt_med.contains("(Compartilhar)"),
        "{pt_med}"
    );
    assert!(pt_med.contains("◐ butler [butler] processando"), "{pt_med}");

    app.set_lang(Lang::Es);
    let es_med = render(&mut app, 100, 34);
    assert!(
        es_med.contains("asistente proactivo")
            && es_med.contains("Documento Compartido")
            && es_med.contains("pulsa")
            && es_med.contains("F5 (Compartir)"),
        "{es_med}"
    );
    assert!(es_med.contains("◐ butler [butler] procesando"), "{es_med}");

    // In /mentions filter, synthetic welcome hides cleanly so mentions_empty appears when no real mentions exist.
    app.set_lang(Lang::En);
    app.run_cmd(Cmd::ToggleMentions);
    let only_mentions_empty = render(&mut app, 140, 34);
    assert!(only_mentions_empty.contains("No messages mentioning you yet."), "{only_mentions_empty}");
    assert!(!only_mentions_empty.contains("proactive assistant"), "{only_mentions_empty}");

    // A live @butler reply targeting `eu-1` only via `mentions: ["eu-1"]` appears under /mentions and removes the empty note.
    app.on_engine_event(Event::Messages {
        messages: vec![Message {
            seq: 1,
            nick: "butler".into(),
            ts: fw_core::config::now_ms(),
            role: Role::Llm,
            native_assistant: true,
            mentions: vec!["eu-1".into()],
            text: "Resumo pronto sem arroba no texto.".into(),
            file_url: None,
            filename: None,
        }],
        mentioned_me: true,
    });
    let with_butler_reply = render(&mut app, 140, 34);
    assert!(with_butler_reply.contains("Resumo pronto sem arroba no texto."), "{with_butler_reply}");

    // Returning to full chat and removing butler restores no_messages only if real messages are empty.
    app.run_cmd(Cmd::ToggleMentions);
    app.state.messages.clear();
    app.chat_cache = None;
    app.on_engine_event(Event::Presence(vec![human]));
    let without_butler = render(&mut app, 140, 34);
    assert!(without_butler.contains("No messages yet. Say hello!"), "{without_butler}");
    assert!(!without_butler.contains("proactive assistant"), "{without_butler}");
}
