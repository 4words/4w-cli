//! The home screen (`4w` with no arguments): rooms (new, open, recent), sharing and tools.
//! Commands run through an injected executor, so this crate does not depend on the CLI.

use crate::clip::{self, CopyResult};
use crate::term::{self, Term};
use crate::text::{clip as clip_text, fmt, wrap};
use crate::theme::Theme;
use fw_core::sanitize::{clean_line, json_masked, text_safe};
use fw_core::{Lang, Result, vault};
use ratatui::Frame;
use ratatui::crossterm::event::{Event as CtEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui_textarea::{TextArea, WrapMode};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// Runs a CLI command (`["text", "-"]`, optional stdin) and returns its JSON result.
pub type Exec = Arc<dyn Fn(Vec<String>, Option<String>) -> Pin<Box<dyn Future<Output = Result<Value>> + Send>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum HubOutcome {
    Quit,
    OpenRoom {
        room: String,
        web_url: Option<String>,
        admin_key: Option<String>,
        nick: Option<String>,
        llm_key: Option<String>,
        llm_name: Option<String>,
        tagid: Option<String>,
    },
}

struct HubStrings {
    tagline: &'static str,
    sec_rooms: &'static str,
    sec_share: &'static str,
    sec_tools: &'static str,
    new_room: (&'static str, &'static str),
    open_room: (&'static str, &'static str),
    recent_desc: &'static str,
    publish_text: (&'static str, &'static str),
    publish_file: (&'static str, &'static str),
    fetch: (&'static str, &'static str),
    delete: (&'static str, &'static str),
    vault: (&'static str, &'static str),
    mcp: (&'static str, &'static str),
    doctor: (&'static str, &'static str),
    keys: (&'static str, &'static str),
    update: (&'static str, &'static str),
    language: (&'static str, &'static str),
    quit: (&'static str, &'static str),
    nav: &'static str,
    form_nav: &'static str,
    form_nav_secret: &'static str,
    result_nav: &'static str,
    details: &'static str,
    menu: &'static str,
    f_markdown: &'static str,
    f_message: &'static str,
    f_agent: &'static str,
    f_tagid: &'static str,
    f_word_lang: &'static str,
    f_room: &'static str,
    f_nick: &'static str,
    f_admin_key: &'static str,
    f_llm_key: &'static str,
    f_pro_key: &'static str,
    f_notify_key: &'static str,
    f_text: &'static str,
    f_file: &'static str,
    f_burn: &'static str,
    f_stream: &'static str,
    f_encrypt: &'static str,
    f_target: &'static str,
    f_output: &'static str,
    f_key: &'static str,
    f_delete_url: &'static str,
    f_json: &'static str,
    f_check: &'static str,
    f_force: &'static str,
    optional: &'static str,
    submit: &'static str,
    required: &'static str,
    busy: &'static str,
    response: &'static str,
    credentials_visible: &'static str,
    error: &'static str,
    copied: &'static str,
    no_clipboard: &'static str,
    confirm_delete: &'static str,
    confirm_vault: &'static str,
    confirm_uninstall: &'static str,
    vault_nav: &'static str,
    maint_nav: &'static str,
    maint_update: &'static str,
    maint_remove: &'static str,
    vault_erased: &'static str,
    mcp_tools: &'static str,
    mcp_empty: &'static str,
    mcp_tab_tools: &'static str,
    mcp_tab_prompts: &'static str,
    mcp_tab_resources: &'static str,
    mcp_hint: &'static str,
    mcp_discover: &'static str,
    mcp_template_label: &'static str,
    owner: &'static str,
    ago: &'static str,
    resize: &'static str,
    keys_saved: &'static str,
    bad_tagid: &'static str,
    bad_pro_key: &'static str,
    bad_notify_key: &'static str,
}

static EN: HubStrings = HubStrings {
    tagline: "Rooms  /  Sharing  /  Tools",
    sec_rooms: "ROOMS",
    sec_share: "SHARING",
    sec_tools: "TOOLS",
    new_room: ("New room", "Create a live room: chat, people, and a shared Markdown document, all in the terminal."),
    open_room: ("Open a room…", "Join any room with its link or four-word code."),
    recent_desc: "Reopen this room from the last 24 hours.",
    publish_text: ("Publish text", "Share text or Markdown with a four-word link. Burn-after-reading is on by default."),
    publish_file: ("Publish a file", "Share a file up to 24 MiB (or 1 GiB with streaming). Optional end-to-end encryption."),
    fetch: ("Fetch a link", "Read or download a four-word link; decrypts with the #key= secret."),
    delete: ("Destroy content", "Delete shared content immediately using its secret delete_url."),
    vault: ("Local vault (24 h)", "Credentials and links you created recently. Secrets stay hidden until you reveal them."),
    mcp: ("MCP explorer", "Browse the tools of the FourWords MCP server and call them with JSON."),
    doctor: ("Connection check", "Test the connection to FourWords and count the available tools."),
    keys: ("Session keys", "Set optional operational PRO key (fwpn_...) and Web Push notify_key for this session."),
    update: ("Update / Remove", "Update 4w in place (signature verified), or remove the CLI and all its data from this computer."),
    language: ("Language", "Switch the interface language (English, Português, Español)."),
    quit: ("Quit", "Close 4w."),
    nav: "↑↓ Navigate   Enter Open   L Language   ? Help   Esc Quit",
    form_nav: "Tab Fields   Ctrl+S Send   Space Toggle   Esc Back",
    form_nav_secret: "Tab Fields   Ctrl+V Reveal   Ctrl+S Send   Esc Back",
    result_nav: "↑↓ Scroll   V Credentials   Y Copy link   D Destroy   Esc Back",
    details: "Details",
    menu: "Menu",
    f_markdown: "Initial document (Markdown)",
    f_message: "Opening message",
    f_agent: "Agent name",
    f_tagid: "Agent tagid (1-10 chars)",
    f_word_lang: "Link/doc language (pt|en|es)",
    f_room: "Room link or code",
    f_nick: "Nickname",
    f_admin_key: "Admin key (fwadm_...)",
    f_llm_key: "Agent key (fwllm_...)",
    f_pro_key: "Operational PRO key (fwpn_32hex)",
    f_notify_key: "Web Push notify key (32hex MD5)",
    f_text: "Text or Markdown",
    f_file: "File path",
    f_burn: "Burn after reading",
    f_stream: "Streaming upload",
    f_encrypt: "Encrypt (AES-256-GCM)",
    f_target: "Link or four-word code",
    f_output: "Save to file",
    f_key: "Decryption key",
    f_delete_url: "Secret delete URL",
    f_json: "JSON arguments",
    f_check: "Only check (--check)",
    f_force: "Force reinstall (--force)",
    optional: "optional",
    submit: "Run",
    required: "Please fill in: {label}",
    busy: "Contacting FourWords…",
    response: "RESPONSE",
    credentials_visible: "RESPONSE · CREDENTIALS VISIBLE",
    error: "ERROR",
    copied: "Link sent to the clipboard",
    no_clipboard: "No clipboard available",
    confirm_delete: "Destroy this content now? Enter confirms, Esc cancels.",
    confirm_vault: "Erase the whole local vault (saved rooms, admin and agent keys, history)? This cannot be undone. Enter confirms, Esc cancels.",
    confirm_uninstall: "Remove 4w from this computer: executable, PATH entries, local vault and settings? This cannot be undone. Enter confirms, Esc cancels.",
    vault_nav: "↑↓ Scroll   V Credentials   D Destroy vault   Esc Back",
    maint_nav: "↑↓ Choose   Enter Open   Esc Back",
    maint_update: "Update 4w",
    maint_remove: "Remove 4w and all data",
    vault_erased: "Vault erased.",
    mcp_tools: "MCP explorer · {n} items",
    mcp_empty: "No items returned.",
    mcp_tab_tools: "Tools",
    mcp_tab_prompts: "Prompts",
    mcp_tab_resources: "Resources",
    mcp_hint: "↑↓ Select  ←→/Tab Section  Enter Run/Read  D Discover  Esc Back",
    mcp_discover: "MCP server discovery",
    mcp_template_label: "Template",
    owner: "owner",
    ago: "{t} ago",
    resize: "4w · enlarge the window",
    keys_saved: "Session keys updated.",
    bad_tagid: "tagid must be 1 to 10 ASCII letters or digits",
    bad_pro_key: "Invalid PRO key: use fwpn_ followed by 32 hex chars",
    bad_notify_key: "Invalid notify key: use 32 hex chars (MD5)",
};

static PT: HubStrings = HubStrings {
    tagline: "Salas  /  Compartilhamento  /  Ferramentas",
    sec_rooms: "SALAS",
    sec_share: "COMPARTILHAR",
    sec_tools: "FERRAMENTAS",
    new_room: ("Nova sala", "Crie uma sala ao vivo: chat, pessoas e um documento Markdown compartilhado, tudo no terminal."),
    open_room: ("Abrir uma sala…", "Entre em qualquer sala pelo link ou pelo código de quatro palavras."),
    recent_desc: "Reabra esta sala das últimas 24 horas.",
    publish_text: ("Publicar texto", "Compartilhe texto ou Markdown com um link de quatro palavras. Leitura única ligada por padrão."),
    publish_file: (
        "Publicar arquivo",
        "Compartilhe um arquivo de até 24 MiB (ou 1 GiB em streaming). Criptografia ponta a ponta opcional.",
    ),
    fetch: ("Buscar um link", "Leia ou baixe um link de quatro palavras; descriptografa com o segredo #key=."),
    delete: ("Destruir conteúdo", "Apague imediatamente um conteúdo usando o delete_url secreto."),
    vault: ("Cofre local (24 h)", "Credenciais e links criados recentemente. Segredos ficam ocultos até você revelar."),
    mcp: ("Explorador MCP", "Veja as ferramentas do servidor MCP do FourWords e chame-as com JSON."),
    doctor: ("Teste de conexão", "Teste a conexão com o FourWords e conte as ferramentas disponíveis."),
    keys: ("Chaves da sessão", "Defina a chave operacional PRO (fwpn_...) e a notify_key de Web Push desta sessão."),
    update: ("Atualizar / Remover", "Atualize o 4w no lugar (assinatura verificada) ou remova o CLI e todos os dados deste computador."),
    language: ("Idioma", "Troque o idioma da interface (English, Português, Español)."),
    quit: ("Sair", "Fechar o 4w."),
    nav: "↑↓ Navegar   Enter Abrir   L Idioma   ? Ajuda   Esc Sair",
    form_nav: "Tab Campos   Ctrl+S Enviar   Espaço Alternar   Esc Voltar",
    form_nav_secret: "Tab Campos   Ctrl+V Revelar   Ctrl+S Enviar   Esc Voltar",
    result_nav: "↑↓ Rolar   V Credenciais   Y Copiar link   D Destruir   Esc Voltar",
    details: "Detalhes",
    menu: "Menu",
    f_markdown: "Documento inicial (Markdown)",
    f_message: "Mensagem de abertura",
    f_agent: "Nome do agente",
    f_tagid: "Tagid do agente (1-10 chars)",
    f_word_lang: "Idioma do link/doc (pt|en|es)",
    f_room: "Link ou código da sala",
    f_nick: "Apelido",
    f_admin_key: "Chave de admin (fwadm_...)",
    f_llm_key: "Chave do agente (fwllm_...)",
    f_pro_key: "Chave PRO operacional (fwpn_32hex)",
    f_notify_key: "Chave Web Push notify (32hex MD5)",
    f_text: "Texto ou Markdown",
    f_file: "Caminho do arquivo",
    f_burn: "Apagar após a leitura",
    f_stream: "Upload em streaming",
    f_encrypt: "Criptografar (AES-256-GCM)",
    f_target: "Link ou código de quatro palavras",
    f_output: "Salvar em arquivo",
    f_key: "Chave de descriptografia",
    f_delete_url: "URL secreta de exclusão",
    f_json: "Argumentos JSON",
    f_check: "Só verificar (--check)",
    f_force: "Forçar reinstalação (--force)",
    optional: "opcional",
    submit: "Executar",
    required: "Preencha: {label}",
    busy: "Conectando ao FourWords…",
    response: "RESPOSTA",
    credentials_visible: "RESPOSTA · CREDENCIAIS VISÍVEIS",
    error: "ERRO",
    copied: "Link enviado à área de transferência",
    no_clipboard: "Sem área de transferência",
    confirm_delete: "Destruir este conteúdo agora? Enter confirma, Esc cancela.",
    confirm_vault: "Apagar todo o cofre local (salas salvas, chaves de admin e de agentes, histórico)? Não há como desfazer. Enter confirma, Esc cancela.",
    confirm_uninstall: "Remover o 4w deste computador: executável, entradas de PATH, cofre local e configurações? Não há como desfazer. Enter confirma, Esc cancela.",
    vault_nav: "↑↓ Rolar   V Credenciais   D Destruir cofre   Esc Voltar",
    maint_nav: "↑↓ Escolher   Enter Abrir   Esc Voltar",
    maint_update: "Atualizar o 4w",
    maint_remove: "Remover o 4w e todos os dados",
    vault_erased: "Cofre apagado.",
    mcp_tools: "Explorador MCP · {n} itens",
    mcp_empty: "Nenhum item retornado.",
    mcp_tab_tools: "Ferramentas",
    mcp_tab_prompts: "Prompts",
    mcp_tab_resources: "Recursos",
    mcp_hint: "↑↓ Selecionar  ←→/Tab Aba  Enter Executar/Ler  D Descobrir  Esc Voltar",
    mcp_discover: "Descoberta do servidor MCP",
    mcp_template_label: "Template",
    owner: "dono",
    ago: "há {t}",
    resize: "4w · amplie a janela",
    keys_saved: "Chaves da sessão atualizadas.",
    bad_tagid: "tagid deve ter 1 a 10 letras ou dígitos ASCII",
    bad_pro_key: "Chave PRO inválida: use fwpn_ seguido de 32 chars hex",
    bad_notify_key: "Notify key inválida: use 32 chars hex (MD5)",
};

static ES: HubStrings = HubStrings {
    tagline: "Salas  /  Compartir  /  Herramientas",
    sec_rooms: "SALAS",
    sec_share: "COMPARTIR",
    sec_tools: "HERRAMIENTAS",
    new_room: ("Nueva sala", "Cree una sala en vivo: chat, personas y un documento Markdown compartido, todo en la terminal."),
    open_room: ("Abrir una sala…", "Entre a cualquier sala con su enlace o código de cuatro palabras."),
    recent_desc: "Reabra esta sala de las últimas 24 horas.",
    publish_text: ("Publicar texto", "Comparta texto o Markdown con un enlace de cuatro palabras. Lectura única activada por defecto."),
    publish_file: (
        "Publicar archivo",
        "Comparta un archivo de hasta 24 MiB (o 1 GiB con streaming). Cifrado de extremo a extremo opcional.",
    ),
    fetch: ("Obtener un enlace", "Lea o descargue un enlace de cuatro palabras; descifra con el secreto #key=."),
    delete: ("Destruir contenido", "Elimine de inmediato un contenido con su delete_url secreto."),
    vault: ("Bóveda local (24 h)", "Credenciales y enlaces creados recientemente. Los secretos quedan ocultos hasta que los revele."),
    mcp: ("Explorador MCP", "Explore las herramientas del servidor MCP de FourWords y llámelas con JSON."),
    doctor: ("Prueba de conexión", "Pruebe la conexión con FourWords y cuente las herramientas disponibles."),
    keys: ("Claves de sesión", "Configure la clave operativa PRO (fwpn_...) y notify_key de Web Push para esta sesión."),
    update: ("Actualizar / Eliminar", "Actualice 4w en su lugar (firma verificada) o elimine la CLI y todos sus datos de este equipo."),
    language: ("Idioma", "Cambie el idioma de la interfaz (English, Português, Español)."),
    quit: ("Salir", "Cerrar 4w."),
    nav: "↑↓ Navegar   Enter Abrir   L Idioma   ? Ayuda   Esc Salir",
    form_nav: "Tab Campos   Ctrl+S Enviar   Espacio Alternar   Esc Volver",
    form_nav_secret: "Tab Campos   Ctrl+V Revelar   Ctrl+S Enviar   Esc Volver",
    result_nav: "↑↓ Desplazar   V Credenciales   Y Copiar enlace   D Destruir   Esc Volver",
    details: "Detalles",
    menu: "Menú",
    f_markdown: "Documento inicial (Markdown)",
    f_message: "Mensaje de apertura",
    f_agent: "Nombre del agente",
    f_tagid: "Tagid del agente (1-10 chars)",
    f_word_lang: "Idioma del enlace/doc (pt|en|es)",
    f_room: "Enlace o código de la sala",
    f_nick: "Apodo",
    f_admin_key: "Clave de admin (fwadm_...)",
    f_llm_key: "Clave del agente (fwllm_...)",
    f_pro_key: "Clave PRO operativa (fwpn_32hex)",
    f_notify_key: "Clave Web Push notify (32hex MD5)",
    f_text: "Texto o Markdown",
    f_file: "Ruta del archivo",
    f_burn: "Borrar tras la lectura",
    f_stream: "Subida por streaming",
    f_encrypt: "Cifrar (AES-256-GCM)",
    f_target: "Enlace o código de cuatro palabras",
    f_output: "Guardar en archivo",
    f_key: "Clave de descifrado",
    f_delete_url: "URL secreta de eliminación",
    f_json: "Argumentos JSON",
    f_check: "Solo verificar (--check)",
    f_force: "Forzar reinstalación (--force)",
    optional: "opcional",
    submit: "Ejecutar",
    required: "Complete: {label}",
    busy: "Conectando a FourWords…",
    response: "RESPUESTA",
    credentials_visible: "RESPUESTA · CREDENCIALES VISIBLES",
    error: "ERROR",
    copied: "Enlace enviado al portapapeles",
    no_clipboard: "Sin portapapeles",
    confirm_delete: "¿Destruir este contenido ahora? Enter confirma, Esc cancela.",
    confirm_vault: "¿Borrar toda la bóveda local (salas guardadas, claves de admin y de agentes, historial)? No se puede deshacer. Enter confirma, Esc cancela.",
    confirm_uninstall: "¿Eliminar 4w de este equipo: ejecutable, entradas de PATH, bóveda local y ajustes? No se puede deshacer. Enter confirma, Esc cancela.",
    vault_nav: "↑↓ Desplazar   V Credenciales   D Destruir bóveda   Esc Volver",
    maint_nav: "↑↓ Elegir   Enter Abrir   Esc Volver",
    maint_update: "Actualizar 4w",
    maint_remove: "Eliminar 4w y todos los datos",
    vault_erased: "Bóveda borrada.",
    mcp_tools: "Explorador MCP · {n} elementos",
    mcp_empty: "No se devolvieron elementos.",
    mcp_tab_tools: "Herramientas",
    mcp_tab_prompts: "Prompts",
    mcp_tab_resources: "Recursos",
    mcp_hint: "↑↓ Elegir  ←→/Tab Sección  Enter Ejecutar/Leer  D Descubrir  Esc Volver",
    mcp_discover: "Descubrimiento del servidor MCP",
    mcp_template_label: "Plantilla",
    owner: "dueño",
    ago: "hace {t}",
    resize: "4w · amplíe la ventana",
    keys_saved: "Claves de sesión actualizadas.",
    bad_tagid: "tagid debe tener de 1 a 10 letras o dígitos ASCII",
    bad_pro_key: "Clave PRO inválida: use fwpn_ seguido de 32 chars hex",
    bad_notify_key: "Notify key inválida: use 32 chars hex (MD5)",
};

fn hs(lang: Lang) -> &'static HubStrings {
    match lang {
        Lang::En => &EN,
        Lang::PtBr => &PT,
        Lang::Es => &ES,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    NewRoom,
    OpenRoom,
    PublishText,
    PublishFile,
    Fetch,
    Delete,
    Vault,
    Mcp,
    Doctor,
    Keys,
    Update,
    Language,
    Quit,
}

#[derive(Debug, Clone)]
enum Item {
    Section(&'static str),
    Act(Act),
    Recent(Box<vault::HistoryEntry>),
}

enum Kind {
    Line,
    Multi,
    Toggle,
}

struct Field {
    id: &'static str,
    label: String,
    hint: String,
    kind: Kind,
    required: bool,
    secret: bool,
    line: crate::app::LineInput,
    area: TextArea<'static>,
    on: bool,
}

impl Field {
    fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    fn with_text(mut self, text: &str) -> Self {
        self.line = crate::app::LineInput::with(text);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum McpTab {
    Tools,
    Prompts,
    Resources,
}

impl McpTab {
    fn next(self) -> Self {
        match self {
            McpTab::Tools => McpTab::Prompts,
            McpTab::Prompts => McpTab::Resources,
            McpTab::Resources => McpTab::Tools,
        }
    }

    fn prev(self) -> Self {
        match self {
            McpTab::Tools => McpTab::Resources,
            McpTab::Prompts => McpTab::Tools,
            McpTab::Resources => McpTab::Prompts,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum McpCallKind {
    Tool,
    Prompt,
    ResourceTemplate,
}

#[derive(Clone)]
struct McpState {
    tab: McpTab,
    tools: Vec<Value>,
    prompts: Vec<Value>,
    resources: Vec<Value>,
    selected: usize,
}

struct Form {
    act: Act,
    title: String,
    fields: Vec<Field>,
    focus: usize,
    reveal: bool,
    error: Option<String>,
    tool: Option<String>,
    mcp_kind: Option<McpCallKind>,
}

struct Viewer {
    title: String,
    value: Value,
    text_cache: Option<(bool, Lang, Vec<String>)>,
    reveal: bool,
    scroll: usize,
    error: bool,
}

enum Screen {
    Menu,
    Form(Form),
    Busy(String),
    Viewer(Viewer),
    Mcp(McpState),
    Confirm { what: Danger, back: Box<Viewer> },
    Maint { selected: usize },
}

#[derive(Debug, Clone)]
enum Danger {
    DeleteContent(String),
    ClearVault,
    Uninstall,
}

enum Msg {
    Done { title: String, outcome: Result<Value>, act: Act },
    McpSurface { tools: Result<Value>, prompts: Result<Value> },
    Copied(CopyResult, String),
}

struct Hub {
    exec: Exec,
    tx: UnboundedSender<Msg>,
    theme: Theme,
    lang: Lang,
    items: Vec<Item>,
    sel: usize,
    screen: Screen,
    toast: Option<(String, std::time::Instant)>,
    dirty: bool,
    quit: Option<HubOutcome>,
    raw_out: Vec<String>,
    /// Which action produced the open viewer (the vault viewer offers "destroy vault").
    viewer_act: Option<Act>,
    mcp_cache: Option<McpState>,
    busy_back_to_mcp: bool,
    /// 4w was removed: leave the hub as soon as the result is dismissed.
    uninstalled: bool,
    pending_room_tagid: Option<String>,
}

fn field(id: &'static str, label: &str, hint: &str, kind: Kind, required: bool, initial_on: bool) -> Field {
    let mut area = TextArea::default();
    area.set_wrap_mode(WrapMode::WordOrGlyph);
    area.set_cursor_line_style(Style::default());
    Field { id, label: label.into(), hint: hint.into(), kind, required, secret: false, line: Default::default(), area, on: initial_on }
}

fn empty_viewer(title: String) -> Viewer {
    Viewer { title, value: Value::Null, text_cache: None, reveal: false, scroll: 0, error: false }
}

fn ago(ms: u64, s: &HubStrings) -> String {
    let secs = fw_core::config::now_ms().saturating_sub(ms) / 1000;
    let t = if secs >= 3600 {
        format!("{}h", secs / 3600)
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    };
    fmt(s.ago, &[("t", &t)])
}

impl Hub {
    fn s(&self) -> &'static HubStrings {
        hs(self.lang)
    }

    fn rebuild(&mut self) {
        let s = self.s();
        let mut items = vec![Item::Section(s.sec_rooms), Item::Act(Act::NewRoom), Item::Act(Act::OpenRoom)];
        for entry in vault::recent_rooms().into_iter().take(5) {
            items.push(Item::Recent(Box::new(entry)));
        }
        items.extend([
            Item::Section(s.sec_share),
            Item::Act(Act::PublishText),
            Item::Act(Act::PublishFile),
            Item::Act(Act::Fetch),
            Item::Act(Act::Delete),
            Item::Section(s.sec_tools),
            Item::Act(Act::Vault),
            Item::Act(Act::Mcp),
            Item::Act(Act::Doctor),
            Item::Act(Act::Keys),
            Item::Act(Act::Update),
            Item::Act(Act::Language),
            Item::Act(Act::Quit),
        ]);
        self.items = items;
        if !matches!(self.items.get(self.sel), Some(Item::Act(_) | Item::Recent(_))) {
            self.sel = 1;
        }
    }

    fn act_info(&self, act: Act) -> (&'static str, &'static str) {
        let s = self.s();
        match act {
            Act::NewRoom => s.new_room,
            Act::OpenRoom => s.open_room,
            Act::PublishText => s.publish_text,
            Act::PublishFile => s.publish_file,
            Act::Fetch => s.fetch,
            Act::Delete => s.delete,
            Act::Vault => s.vault,
            Act::Mcp => s.mcp,
            Act::Doctor => s.doctor,
            Act::Keys => s.keys,
            Act::Update => s.update,
            Act::Language => s.language,
            Act::Quit => s.quit,
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), std::time::Instant::now() + Duration::from_secs(4)));
        self.dirty = true;
    }

    fn move_sel(&mut self, delta: isize) {
        let len = self.items.len() as isize;
        let mut i = self.sel as isize;
        loop {
            i = (i + delta).rem_euclid(len);
            if matches!(self.items[i as usize], Item::Act(_) | Item::Recent(_)) {
                break;
            }
        }
        self.sel = i as usize;
    }

    fn open_form(&mut self, act: Act) {
        self.pending_room_tagid = None;
        let s = self.s();
        let opt = s.optional;
        let (title, _) = self.act_info(act);
        let fields = match act {
            Act::NewRoom => vec![
                field("markdown", s.f_markdown, opt, Kind::Multi, false, false),
                field("message", s.f_message, opt, Kind::Line, false, false),
                field("llm_name", s.f_agent, opt, Kind::Line, false, false),
                field("tagid", s.f_tagid, opt, Kind::Line, false, false),
                field("word_lang", s.f_word_lang, opt, Kind::Line, false, false),
            ],
            Act::OpenRoom => vec![
                field("room", s.f_room, "lua-gato-sol-rio-123456789", Kind::Line, true, false),
                field("nick", s.f_nick, opt, Kind::Line, false, false),
                field("admin_key", s.f_admin_key, opt, Kind::Line, false, false).secret(),
                field("llm_key", s.f_llm_key, opt, Kind::Line, false, false).secret(),
                field("llm_name", s.f_agent, opt, Kind::Line, false, false),
                field("tagid", s.f_tagid, opt, Kind::Line, false, false),
            ],
            Act::Keys => {
                let pro_current = current_session_pro_key().unwrap_or_default();
                let notify_current = current_session_notify_key().unwrap_or_default();
                vec![
                    field("pro_key", s.f_pro_key, opt, Kind::Line, false, false).secret().with_text(&pro_current),
                    field("notify_key", s.f_notify_key, opt, Kind::Line, false, false).secret().with_text(&notify_current),
                ]
            }
            Act::PublishText => vec![
                field("text", s.f_text, "", Kind::Multi, true, false),
                field("burn", s.f_burn, "", Kind::Toggle, false, true),
                field("encrypt", s.f_encrypt, "", Kind::Toggle, false, false),
                field("word_lang", s.f_word_lang, opt, Kind::Line, false, false),
            ],
            Act::PublishFile => vec![
                field("file", s.f_file, "~/report.pdf", Kind::Line, true, false),
                field("burn", s.f_burn, "", Kind::Toggle, false, true),
                field("stream", s.f_stream, "", Kind::Toggle, false, false),
                field("encrypt", s.f_encrypt, "", Kind::Toggle, false, false),
                field("word_lang", s.f_word_lang, opt, Kind::Line, false, false),
            ],
            Act::Fetch => vec![
                field("target", s.f_target, "lua-gato-sol-rio-123456789#key=…", Kind::Line, true, false),
                field("output", s.f_output, opt, Kind::Line, false, false),
                field("key", s.f_key, opt, Kind::Line, false, false),
            ],
            Act::Delete => vec![field("delete_url", s.f_delete_url, "https://4words.aletheia.land/d/…", Kind::Line, true, false)],
            Act::Update => {
                vec![field("check", s.f_check, "", Kind::Toggle, false, true), field("force", s.f_force, "", Kind::Toggle, false, false)]
            }
            _ => vec![],
        };
        self.screen =
            Screen::Form(Form { act, title: title.into(), fields, focus: 0, reveal: false, error: None, tool: None, mcp_kind: None });
    }

    fn activate(&mut self) {
        match self.items.get(self.sel).cloned() {
            Some(Item::Act(act)) => match act {
                Act::Quit => self.quit = Some(HubOutcome::Quit),
                Act::Language => {
                    self.lang = self.lang.next();
                    fw_core::lang::set_override(self.lang);
                    let _ = fw_core::config::save_lang(self.lang);
                    self.rebuild();
                }
                Act::Update => self.screen = Screen::Maint { selected: 0 },
                Act::Vault => self.run(Act::Vault, vec!["history".into()], None),
                Act::Doctor => self.run(Act::Doctor, vec!["doctor".into()], None),
                Act::Mcp => {
                    self.screen = Screen::Busy(self.s().busy.into());
                    let exec = self.exec.clone();
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let (tools, prompts, res_out) = tokio::join!(
                            exec(vec!["mcp".into(), "list".into()], None),
                            exec(vec!["mcp".into(), "prompts".into()], None),
                            exec(vec!["mcp".into(), "resources".into()], None),
                        );
                        let merged = serde_json::json!({
                            "prompts": prompts.ok(),
                            "resources": res_out.ok(),
                        });
                        let _ = tx.send(Msg::McpSurface { tools, prompts: Ok(merged) });
                    });
                }
                other => self.open_form(other),
            },
            Some(Item::Recent(entry)) => {
                let room = entry.link().unwrap_or_default().to_string();
                let web_url = entry.url.clone().filter(|u| u.contains("/chat/"));
                let admin_key = entry.admin_key.clone().or_else(|| vault::admin_key_for(&room));
                self.quit = Some(HubOutcome::OpenRoom { room, web_url, admin_key, nick: None, llm_key: None, llm_name: None, tagid: None });
            }
            _ => {}
        }
    }

    fn run(&mut self, act: Act, args: Vec<String>, input: Option<String>) {
        let title = self.act_info(act).0.to_string();
        self.busy_back_to_mcp = act == Act::Mcp;
        self.screen = Screen::Busy(title.clone());
        let exec = self.exec.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let outcome = exec(args, input).await;
            let _ = tx.send(Msg::Done { title, outcome, act });
        });
    }

    fn submit(&mut self) {
        let s = self.s();
        let Screen::Form(form) = &mut self.screen else { return };
        let get = |id: &str| -> String {
            form.fields
                .iter()
                .find(|f| f.id == id)
                .map(|f| match f.kind {
                    Kind::Multi => f.area.lines().join("\n"),
                    _ => f.line.text.clone(),
                })
                .unwrap_or_default()
        };
        let opt_trim = |id: &str| -> Option<String> {
            let v = get(id);
            let t = v.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        let on = |id: &str| form.fields.iter().find(|f| f.id == id).is_some_and(|f| f.on);
        if let Some(missing) = form.fields.iter().position(|f| {
            f.required
                && (match f.kind {
                    Kind::Multi => f.area.lines().join("\n"),
                    _ => f.line.text.clone(),
                })
                .trim()
                .is_empty()
        }) {
            form.focus = missing;
            form.error = Some(fmt(s.required, &[("label", &form.fields[missing].label)]));
            self.dirty = true;
            return;
        }
        let act = form.act;
        let burn = if on("burn") { "--burn" } else { "--no-burn" };
        let (args, input): (Vec<String>, Option<String>) = match act {
            Act::NewRoom => {
                let md = get("markdown");
                let mut a = vec!["room".to_string(), "create".to_string()];
                if !md.trim().is_empty() {
                    a.extend(["--doc".into(), "-".into()]);
                }
                if !get("message").trim().is_empty() {
                    a.extend(["--message".into(), get("message").trim().into()]);
                }
                let has_agent = !get("llm_name").trim().is_empty();
                if has_agent {
                    a.extend(["--llm-name".into(), get("llm_name").trim().into()]);
                } else {
                    // The owner joins as the room's human participant; avoid adding a ghost agent.
                    a.push("--no-join".into());
                }
                if let Some(tag) = opt_trim("tagid") {
                    if !valid_tagid(&tag) {
                        form.error = Some(s.bad_tagid.into());
                        self.dirty = true;
                        return;
                    }
                    if has_agent {
                        a.extend(["--tagid".into(), tag]);
                    } else {
                        self.pending_room_tagid = Some(tag);
                    }
                }
                if !get("word_lang").trim().is_empty() {
                    a.extend(["--word-lang".into(), get("word_lang").trim().into()]);
                }
                (a, (!md.trim().is_empty()).then_some(md))
            }
            Act::OpenRoom => {
                let tagid = opt_trim("tagid");
                if tagid.as_deref().is_some_and(|t| !valid_tagid(t)) {
                    form.error = Some(s.bad_tagid.into());
                    self.dirty = true;
                    return;
                }
                let room = get("room").trim().to_string();
                let web_url = vault::room_url_for(&room);
                self.quit = Some(HubOutcome::OpenRoom {
                    room,
                    web_url,
                    admin_key: opt_trim("admin_key"),
                    nick: opt_trim("nick"),
                    llm_key: opt_trim("llm_key"),
                    llm_name: opt_trim("llm_name"),
                    tagid,
                });
                return;
            }
            Act::Keys => {
                let pro_raw = get("pro_key");
                let notify_raw = get("notify_key");
                let pro = match validate_pro_key(&pro_raw) {
                    Ok(v) => v,
                    Err(()) => {
                        form.error = Some(s.bad_pro_key.into());
                        self.dirty = true;
                        return;
                    }
                };
                let notify = match validate_notify_key(&notify_raw) {
                    Ok(v) => v,
                    Err(()) => {
                        form.error = Some(s.bad_notify_key.into());
                        self.dirty = true;
                        return;
                    }
                };
                match pro {
                    Some(k) => fw_core::mcp::set_default_pro_key(k),
                    None => fw_core::mcp::clear_default_pro_key(),
                }
                match notify {
                    Some(k) => fw_core::mcp::set_default_notify(k),
                    None => fw_core::mcp::clear_default_notify(),
                }
                self.screen = Screen::Menu;
                self.toast(s.keys_saved);
                return;
            }
            Act::PublishText => {
                let mut a = vec!["text".to_string(), burn.to_string()];
                if on("encrypt") {
                    a.push("--encrypt".into());
                }
                if !get("word_lang").trim().is_empty() {
                    a.extend(["--word-lang".into(), get("word_lang").trim().into()]);
                }
                a.push("-".into());
                (a, Some(get("text")))
            }
            Act::PublishFile => {
                let mut a = vec!["file".to_string(), burn.to_string()];
                if on("stream") {
                    a.push("--stream".into());
                }
                if on("encrypt") {
                    a.push("--encrypt".into());
                }
                if !get("word_lang").trim().is_empty() {
                    a.extend(["--word-lang".into(), get("word_lang").trim().into()]);
                }
                a.extend(["--".into(), crate::util::expand_home(get("file").trim())]);
                (a, None)
            }
            Act::Fetch => {
                let mut a = vec!["get".to_string(), get("target").trim().to_string()];
                if !get("output").trim().is_empty() {
                    a.extend(["--output".into(), crate::util::expand_home(get("output").trim())]);
                }
                if !get("key").trim().is_empty() {
                    a.extend(["--key".into(), get("key").trim().into()]);
                }
                (a, None)
            }
            Act::Delete => {
                let url = get("delete_url").trim().to_string();
                let back =
                    Viewer { title: s.delete.0.into(), value: Value::Null, text_cache: None, reveal: false, scroll: 0, error: false };
                self.screen = Screen::Confirm { what: Danger::DeleteContent(url), back: Box::new(back) };
                return;
            }
            Act::Update => {
                let mut a = vec!["update".to_string()];
                if on("check") {
                    a.push("--check".into());
                }
                if on("force") {
                    a.push("--force".into());
                }
                (a, None)
            }
            Act::Mcp => {
                let name = form.tool.clone().unwrap_or_default();
                match form.mcp_kind.unwrap_or(McpCallKind::Tool) {
                    McpCallKind::Tool => (vec!["mcp".into(), "call".into(), name, "-".into()], Some(get("json"))),
                    McpCallKind::Prompt => (vec!["mcp".into(), "prompt".into(), name, "-".into()], Some(get("json"))),
                    McpCallKind::ResourceTemplate => {
                        let room_raw = get("room").trim().to_string();
                        let room_tok = fw_core::vault::room_token(&room_raw).unwrap_or(room_raw);
                        let uri = name.replace("{room}", &room_tok);
                        (vec!["mcp".into(), "read".into(), uri], None)
                    }
                }
            }
            _ => return,
        };
        self.run(act, args, input);
    }

    fn on_msg(&mut self, msg: Msg) {
        self.dirty = true;
        match msg {
            Msg::Done { title, outcome, act } => {
                self.busy_back_to_mcp = false;
                self.viewer_act = Some(act);
                let pending_tagid = if act == Act::NewRoom { self.pending_room_tagid.take() } else { None };
                match outcome {
                    Ok(value) => {
                        if act == Act::Vault && value.get("cleared").and_then(Value::as_bool) == Some(true) {
                            self.screen = Screen::Menu;
                            self.rebuild();
                            self.toast(self.s().vault_erased);
                            return;
                        }
                        if value.get("uninstalled").and_then(Value::as_bool) == Some(true) {
                            self.uninstalled = true;
                        }
                        if act == Act::NewRoom {
                            let web_url = value.get("url").and_then(Value::as_str).map(str::to_string);
                            let room = value.get("fourwords_url").or_else(|| value.get("url")).and_then(Value::as_str).map(str::to_string);
                            if let Some(room) = room {
                                let admin_key = value.get("admin_key").and_then(Value::as_str).map(str::to_string);
                                self.quit = Some(HubOutcome::OpenRoom {
                                    room,
                                    web_url,
                                    admin_key,
                                    nick: None,
                                    llm_key: None,
                                    llm_name: None,
                                    tagid: pending_tagid,
                                });
                                return;
                            }
                        }
                        self.screen = Screen::Viewer(Viewer { title, value, text_cache: None, reveal: false, scroll: 0, error: false });
                        self.rebuild();
                    }
                    Err(e) => {
                        self.screen = Screen::Viewer(Viewer {
                            title: self.s().error.into(),
                            value: Value::String(e.to_string()),
                            text_cache: None,
                            reveal: false,
                            scroll: 0,
                            error: true,
                        });
                    }
                }
            }
            Msg::McpSurface { tools, prompts: extra } => match tools {
                Ok(Value::Array(tools)) => {
                    let extra_val = extra.unwrap_or(Value::Null);
                    let prompts = extra_val.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default();
                    let mut resources = extra_val.pointer("/resources/resources").and_then(Value::as_array).cloned().unwrap_or_default();
                    let templates =
                        extra_val.pointer("/resources/resourceTemplates").and_then(Value::as_array).cloned().unwrap_or_default();
                    resources.extend(templates);
                    if tools.is_empty() && prompts.is_empty() && resources.is_empty() {
                        self.screen = Screen::Viewer(Viewer {
                            title: self.s().mcp.0.into(),
                            value: Value::String(self.s().mcp_empty.into()),
                            text_cache: None,
                            reveal: false,
                            scroll: 0,
                            error: false,
                        });
                    } else {
                        let mcp = McpState { tab: McpTab::Tools, tools, prompts, resources, selected: 0 };
                        self.mcp_cache = Some(mcp.clone());
                        self.screen = Screen::Mcp(mcp);
                    }
                }
                Ok(_) => {
                    self.screen = Screen::Viewer(Viewer {
                        title: self.s().mcp.0.into(),
                        value: Value::String(self.s().mcp_empty.into()),
                        text_cache: None,
                        reveal: false,
                        scroll: 0,
                        error: false,
                    })
                }
                Err(e) => {
                    self.screen = Screen::Viewer(Viewer {
                        title: self.s().error.into(),
                        value: Value::String(e.to_string()),
                        text_cache: None,
                        reveal: false,
                        scroll: 0,
                        error: true,
                    })
                }
            },
            Msg::Copied(result, text) => match result {
                CopyResult::Tool(_) => self.toast(self.s().copied),
                CopyResult::Osc52 => {
                    self.raw_out.push(clip::osc52(&text));
                    self.toast(self.s().copied);
                }
                CopyResult::Unavailable => self.toast(self.s().no_clipboard),
            },
        }
    }

    fn key(&mut self, key: KeyEvent) {
        self.dirty = true;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = Some(HubOutcome::Quit);
            return;
        }
        match &mut self.screen {
            Screen::Menu => match key.code {
                KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
                KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
                KeyCode::Enter => self.activate(),
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    self.lang = self.lang.next();
                    fw_core::lang::set_override(self.lang);
                    let _ = fw_core::config::save_lang(self.lang);
                    self.rebuild();
                }
                KeyCode::Esc | KeyCode::Char('q') => self.quit = Some(HubOutcome::Quit),
                _ => {}
            },
            Screen::Form(form) => {
                let last = form.fields.len();
                let is_mcp_form = form.act == Act::Mcp;
                match key.code {
                    KeyCode::Esc => {
                        if is_mcp_form && let Some(mcp) = self.mcp_cache.clone() {
                            self.screen = Screen::Mcp(mcp);
                        } else {
                            self.screen = Screen::Menu;
                        }
                    }
                    KeyCode::Char('v') if ctrl => form.reveal = !form.reveal,
                    KeyCode::Char('s') if ctrl => self.submit(),
                    KeyCode::F(2) => self.submit(),
                    KeyCode::Tab => form.focus = (form.focus + 1) % (last + 1),
                    KeyCode::BackTab => form.focus = (form.focus + last) % (last + 1),
                    _ => {
                        if form.focus == last {
                            if key.code == KeyCode::Enter {
                                self.submit();
                            }
                            return;
                        }
                        let multi = matches!(form.fields[form.focus].kind, Kind::Multi);
                        let f = &mut form.fields[form.focus];
                        match f.kind {
                            Kind::Toggle => {
                                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                                    f.on = !f.on;
                                }
                            }
                            Kind::Multi => {
                                f.area.input(key);
                            }
                            Kind::Line => {
                                if key.code == KeyCode::Enter {
                                    form.focus += 1;
                                } else {
                                    f.line.key(&key);
                                }
                            }
                        }
                        let _ = multi;
                        form.error = None;
                    }
                }
            }
            Screen::Busy(_) => {
                if key.code == KeyCode::Esc {
                    if self.busy_back_to_mcp
                        && let Some(mcp) = self.mcp_cache.clone()
                    {
                        self.screen = Screen::Mcp(mcp);
                    } else {
                        self.screen = Screen::Menu;
                    }
                    self.busy_back_to_mcp = false;
                }
            }
            Screen::Viewer(v) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    if self.uninstalled {
                        self.quit = Some(HubOutcome::Quit);
                        return;
                    }
                    if self.viewer_act == Some(Act::Mcp)
                        && let Some(mcp) = self.mcp_cache.clone()
                    {
                        self.viewer_act = None;
                        self.screen = Screen::Mcp(mcp);
                    } else {
                        self.viewer_act = None;
                        self.screen = Screen::Menu;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => v.scroll = v.scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => v.scroll += 1,
                KeyCode::PageUp => v.scroll = v.scroll.saturating_sub(10),
                KeyCode::PageDown => v.scroll += 10,
                KeyCode::Home => v.scroll = 0,
                KeyCode::Char('v') | KeyCode::Char('V') if !v.error => {
                    v.reveal = !v.reveal;
                    v.text_cache = None;
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if let Some(link) = public_link(&v.value) {
                        let tx = self.tx.clone();
                        tokio::spawn(async move {
                            let result = clip::copy(&link).await;
                            let _ = tx.send(Msg::Copied(result, link));
                        });
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if let Some(url) = delete_link(&v.value) {
                        let back = Viewer {
                            title: v.title.clone(),
                            value: v.value.clone(),
                            text_cache: None,
                            reveal: false,
                            scroll: 0,
                            error: false,
                        };
                        self.screen = Screen::Confirm { what: Danger::DeleteContent(url), back: Box::new(back) };
                    } else if self.viewer_act == Some(Act::Vault) {
                        self.screen = Screen::Confirm { what: Danger::ClearVault, back: Box::new(empty_viewer(String::new())) };
                    }
                }
                _ => {}
            },
            Screen::Mcp(mcp) => {
                let active_len = match mcp.tab {
                    McpTab::Tools => mcp.tools.len(),
                    McpTab::Prompts => mcp.prompts.len(),
                    McpTab::Resources => mcp.resources.len(),
                };
                let mut launch_cmd: Option<(String, Vec<String>)> = None;
                let mut open_form: Option<Form> = None;
                let mut exit_mcp = false;
                match key.code {
                    KeyCode::Esc => exit_mcp = true,
                    KeyCode::Right | KeyCode::Tab => {
                        mcp.tab = mcp.tab.next();
                        mcp.selected = 0;
                    }
                    KeyCode::Left | KeyCode::BackTab => {
                        mcp.tab = mcp.tab.prev();
                        mcp.selected = 0;
                    }
                    KeyCode::Up | KeyCode::Char('k') => mcp.selected = mcp.selected.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') if active_len > 0 => mcp.selected = (mcp.selected + 1).min(active_len - 1),
                    KeyCode::Char('d') | KeyCode::Char('D') => {
                        launch_cmd = Some((hs(self.lang).mcp_discover.to_string(), vec!["mcp".into(), "discover".into()]));
                    }
                    KeyCode::Enter if active_len > 0 => {
                        let sel = mcp.selected.min(active_len - 1);
                        let s = hs(self.lang);
                        match mcp.tab {
                            McpTab::Tools => {
                                let tool = mcp.tools[sel].clone();
                                let name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                                let skeleton = tool_json_skeleton(&tool);
                                let mut f = field("json", s.f_json, "{}", Kind::Multi, false, false);
                                f.area.insert_str(&skeleton);
                                open_form = Some(Form {
                                    act: Act::Mcp,
                                    title: name.clone(),
                                    fields: vec![f],
                                    focus: 0,
                                    reveal: false,
                                    error: None,
                                    tool: Some(name),
                                    mcp_kind: Some(McpCallKind::Tool),
                                });
                            }
                            McpTab::Prompts => {
                                let prompt = mcp.prompts[sel].clone();
                                let name = prompt.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                                let skeleton = prompt_json_skeleton(&prompt);
                                let mut f = field("json", s.f_json, "{}", Kind::Multi, false, false);
                                f.area.insert_str(&skeleton);
                                open_form = Some(Form {
                                    act: Act::Mcp,
                                    title: name.clone(),
                                    fields: vec![f],
                                    focus: 0,
                                    reveal: false,
                                    error: None,
                                    tool: Some(name),
                                    mcp_kind: Some(McpCallKind::Prompt),
                                });
                            }
                            McpTab::Resources => {
                                let item = mcp.resources[sel].clone();
                                if let Some(uri) = item.get("uri").and_then(Value::as_str) {
                                    let title =
                                        item.get("title").or_else(|| item.get("name")).and_then(Value::as_str).unwrap_or(uri).to_string();
                                    launch_cmd = Some((title, vec!["mcp".into(), "read".into(), uri.to_string()]));
                                } else if let Some(tmpl) = item.get("uriTemplate").and_then(Value::as_str) {
                                    let f = field("room", s.f_room, "lua-gato-sol-rio-123456789", Kind::Line, true, false);
                                    open_form = Some(Form {
                                        act: Act::Mcp,
                                        title: tmpl.to_string(),
                                        fields: vec![f],
                                        focus: 0,
                                        reveal: false,
                                        error: None,
                                        tool: Some(tmpl.to_string()),
                                        mcp_kind: Some(McpCallKind::ResourceTemplate),
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let snapshot = mcp.clone();
                self.mcp_cache = Some(snapshot);
                if exit_mcp {
                    self.viewer_act = None;
                    self.busy_back_to_mcp = false;
                    self.screen = Screen::Menu;
                } else if let Some((title, args)) = launch_cmd {
                    self.run_named(title, Act::Mcp, args);
                } else if let Some(form) = open_form {
                    self.screen = Screen::Form(form);
                }
            }
            Screen::Confirm { what, back } => match key.code {
                KeyCode::Enter => {
                    let what = what.clone();
                    let title = back.title.clone();
                    match what {
                        Danger::DeleteContent(url) => self.run_named(title, Act::Delete, vec!["delete".into(), url]),
                        Danger::ClearVault => {
                            self.run_named(hs(self.lang).vault.0.into(), Act::Vault, vec!["history".into(), "--clear".into()])
                        }
                        Danger::Uninstall => {
                            self.run_named(hs(self.lang).update.0.into(), Act::Update, vec!["uninstall".into(), "--yes".into()])
                        }
                    }
                }
                KeyCode::Esc => self.screen = Screen::Menu,
                _ => {}
            },
            Screen::Maint { selected } => match key.code {
                KeyCode::Esc => self.screen = Screen::Menu,
                KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *selected = (*selected + 1).min(1),
                KeyCode::Enter => {
                    if *selected == 0 {
                        self.open_form(Act::Update);
                    } else {
                        self.screen = Screen::Confirm { what: Danger::Uninstall, back: Box::new(empty_viewer(String::new())) };
                    }
                }
                _ => {}
            },
        }
    }

    fn run_named(&mut self, title: String, act: Act, args: Vec<String>) {
        self.busy_back_to_mcp = act == Act::Mcp;
        self.screen = Screen::Busy(title.clone());
        let exec = self.exec.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let outcome = exec(args, None).await;
            let _ = tx.send(Msg::Done { title, outcome, act });
        });
    }
}

fn public_link(value: &Value) -> Option<String> {
    ["fourwords_url", "url"]
        .iter()
        .find_map(|k| value.get(*k).and_then(Value::as_str))
        .filter(|u| u.starts_with("http"))
        .map(|u| u.to_string())
}

fn delete_link(value: &Value) -> Option<String> {
    ["delete_url", "deleteUrl"].iter().find_map(|k| value.get(*k).and_then(Value::as_str)).map(str::to_string)
}

// ---- rendering -----------------------------------------------------------------------------

fn block<'a>(th: &Theme, title: &str, focused: bool) -> Block<'a> {
    let style = if focused { th.border_focus } else { th.border };
    let bt = if th.unicode { BorderType::Rounded } else { BorderType::Plain };
    Block::bordered().border_type(bt).border_style(style).title(Line::from(vec![
        Span::raw(" "),
        Span::styled(title.to_string(), if focused { th.accent } else { th.dim }),
        Span::raw(" "),
    ]))
}

fn draw(f: &mut Frame, hub: &mut Hub) {
    let area = f.area();
    let th = hub.theme.clone();
    let s = hub.s();
    if area.width < 26 || area.height < 8 {
        f.render_widget(Paragraph::new(Line::styled(s.resize, th.accent)), area);
        return;
    }
    let rows = Layout::vertical([Constraint::Length(2), Constraint::Min(3), Constraint::Length(1)]).split(area);
    let title = format!("F O U R W O R D S   4w {}", fw_core::VERSION);
    f.render_widget(
        Paragraph::new(vec![
            Line::from(vec![Span::styled(title, th.brand)]),
            Line::styled(format!("{}  [{}]", s.tagline, hub.lang.code().to_uppercase()), th.dim),
        ]),
        rows[0],
    );
    match &mut hub.screen {
        Screen::Menu => draw_menu(f, hub, rows[1]),
        Screen::Form(_) => draw_form(f, hub, rows[1]),
        Screen::Busy(title) => {
            let b = block(&th, title, true);
            let inner = b.inner(rows[1]);
            f.render_widget(b, rows[1]);
            f.render_widget(Paragraph::new(Line::styled(format!(" {}", s.busy), th.accent)), inner);
        }
        Screen::Viewer(_) => draw_viewer(f, hub, rows[1]),
        Screen::Mcp(_) => draw_mcp(f, hub, rows[1]),
        Screen::Confirm { what, .. } => {
            let (title, detail, question) = match what {
                Danger::DeleteContent(url) => (s.delete.0, fw_core::sanitize::mask_secrets(url, hub.lang), s.confirm_delete),
                Danger::ClearVault => (s.vault.0, String::new(), s.confirm_vault),
                Danger::Uninstall => (s.update.0, String::new(), s.confirm_uninstall),
            };
            let b = block(&th, title, true);
            let inner = b.inner(rows[1]);
            f.render_widget(b, rows[1]);
            let mut lines = Vec::new();
            if !detail.is_empty() {
                lines.push(Line::styled(format!(" {detail}"), th.dim));
                lines.push(Line::default());
            }
            lines.push(Line::styled(format!(" {question}"), th.warn));
            f.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), inner);
        }
        Screen::Maint { selected } => {
            let b = block(&th, s.update.0, true);
            let inner = b.inner(rows[1]);
            f.render_widget(b, rows[1]);
            let lines: Vec<Line> = [s.maint_update, s.maint_remove]
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let style = if i == *selected {
                        th.selected
                    } else if i == 1 {
                        th.warn
                    } else {
                        th.text
                    };
                    Line::styled(format!(" {} {label} ", if i == *selected { "›" } else { " " }), style)
                })
                .collect();
            f.render_widget(Paragraph::new(lines), inner);
        }
    }
    let footer = if let Some((text, until)) = &hub.toast {
        if *until > std::time::Instant::now() { Some(Line::styled(format!(" {text}"), th.ok.add_modifier(Modifier::BOLD))) } else { None }
    } else {
        None
    };
    let hint = match &hub.screen {
        Screen::Menu => s.nav,
        Screen::Form(form) if form.fields.iter().any(|f| f.secret) => s.form_nav_secret,
        Screen::Form(_) => s.form_nav,
        Screen::Viewer(_) if hub.viewer_act == Some(Act::Vault) => s.vault_nav,
        Screen::Viewer(_) => s.result_nav,
        Screen::Maint { .. } => s.maint_nav,
        Screen::Mcp(_) => s.mcp_hint,
        _ => "Esc Back",
    };
    f.render_widget(
        Paragraph::new(footer.unwrap_or_else(|| Line::styled(format!(" {}", clip_text(hint, area.width as usize - 1, "…")), th.dim))),
        rows[2],
    );
}

fn draw_menu(f: &mut Frame, hub: &Hub, area: Rect) {
    let th = &hub.theme;
    let s = hub.s();
    let wide = area.width >= 82;
    let cols = if wide {
        Layout::horizontal([Constraint::Length(36), Constraint::Min(20)]).split(area)
    } else {
        Layout::horizontal([Constraint::Min(10)]).split(area)
    };
    let b = block(th, s.menu, true);
    let inner = b.inner(cols[0]);
    f.render_widget(b, cols[0]);
    let h = inner.height as usize;
    let skip = hub.sel.saturating_sub(h.saturating_sub(3));
    let mut lines: Vec<Line> = Vec::new();
    for (i, item) in hub.items.iter().enumerate().skip(skip).take(h) {
        match item {
            Item::Section(name) => lines.push(Line::styled(format!(" {name}"), th.brand)),
            Item::Act(act) => {
                let (title, _) = hub.act_info(*act);
                let style = if i == hub.sel { th.selected } else { th.text };
                lines.push(Line::styled(format!(" {} {title} ", if i == hub.sel { "›" } else { " " }), style));
            }
            Item::Recent(entry) => {
                let link = entry.link().unwrap_or("?");
                let short = crate::util::room_slug(link);
                let owner = if entry.admin_key.is_some() || vault::admin_key_for(link).is_some() {
                    format!(" [{}]", s.owner)
                } else {
                    String::new()
                };
                let text = format!(
                    " {} ↪ {} · {}{}",
                    if i == hub.sel { "›" } else { " " },
                    clip_text(&short, 22, "…"),
                    ago(entry.created_at, s),
                    owner
                );
                lines.push(Line::styled(text, if i == hub.sel { th.selected } else { th.text }));
            }
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
    if wide {
        let b = block(th, s.details, false);
        let inner = b.inner(cols[1]);
        f.render_widget(b, cols[1]);
        let (title, desc, extra) = match hub.items.get(hub.sel) {
            Some(Item::Act(act)) => {
                let (t, d) = hub.act_info(*act);
                (t.to_string(), d.to_string(), String::new())
            }
            Some(Item::Recent(e)) => {
                (crate::util::room_slug(e.link().unwrap_or("")), s.recent_desc.to_string(), e.link().unwrap_or("").to_string())
            }
            _ => (String::new(), String::new(), String::new()),
        };
        let mut lines = vec![Line::styled(format!(" {title}"), th.accent), Line::default()];
        for row in wrap(&desc, inner.width as usize - 2) {
            lines.push(Line::raw(format!(" {row}")));
        }
        if !extra.is_empty() {
            lines.push(Line::default());
            lines.push(Line::styled(format!(" {extra}"), th.dim));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

fn draw_form(f: &mut Frame, hub: &mut Hub, area: Rect) {
    let th = hub.theme.clone();
    let s = hub.s();
    let Screen::Form(form) = &mut hub.screen else { return };
    let b = block(&th, &form.title, true);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let mut y = inner.y;
    let bottom = inner.y + inner.height;
    let last = form.fields.len();
    let focus = form.focus;
    let reveal = form.reveal;
    // first visible field: keep the focused one on screen
    let heights: Vec<u16> = form
        .fields
        .iter()
        .map(|f| match f.kind {
            Kind::Multi => 7,
            _ => 3,
        })
        .collect();
    let mut start = 0usize;
    while start < focus.min(last.saturating_sub(1))
        && heights[start..=focus.min(last.saturating_sub(1))].iter().sum::<u16>() + 2 > inner.height
    {
        start += 1;
    }
    for (i, field) in form.fields.iter_mut().enumerate().skip(start) {
        let h = heights[i];
        if y + h > bottom.saturating_sub(2) {
            break;
        }
        let focused = i == focus;
        let label = format!("{}{}", field.label, if field.required { " *" } else { "" });
        f.render_widget(
            Paragraph::new(Line::styled(format!(" {label}"), if focused { th.accent } else { th.dim })),
            Rect { x: inner.x, y, width: inner.width, height: 1 },
        );
        let body = Rect { x: inner.x + 1, y: y + 1, width: inner.width.saturating_sub(2), height: h - 1 };
        match field.kind {
            Kind::Toggle => {
                let text = format!("{} {}", if field.on { "[x]" } else { "[ ]" }, if field.on { "on" } else { "off" });
                f.render_widget(
                    Paragraph::new(Line::styled(text, if focused { th.selected } else { th.text })),
                    Rect { height: 1, ..body },
                );
            }
            Kind::Line => {
                let line = if field.line.text.is_empty() && !focused {
                    Line::styled(field.hint.clone(), th.dim)
                } else if field.secret && !reveal {
                    masked_line_with_cursor(&field.line, &th, focused)
                } else {
                    line_with_cursor(&field.line, &th, focused)
                };
                f.render_widget(Paragraph::new(line), Rect { height: 1, ..body });
            }
            Kind::Multi => {
                let bb = Block::bordered()
                    .border_type(if th.unicode { BorderType::Rounded } else { BorderType::Plain })
                    .border_style(if focused { th.border_focus } else { th.border });
                let ib = bb.inner(body);
                f.render_widget(bb, body);
                field.area.set_cursor_style(if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() });
                f.render_widget(&field.area, ib);
            }
        }
        y += h;
    }
    let submit_style = if focus == last { th.selected } else { th.accent };
    let by = bottom.saturating_sub(1);
    let status = form
        .error
        .clone()
        .map(|e| Line::styled(format!(" {e}"), th.err))
        .unwrap_or_else(|| Line::styled(format!(" › {} (Ctrl+S)", s.submit), submit_style));
    f.render_widget(Paragraph::new(status), Rect { x: inner.x, y: by, width: inner.width, height: 1 });
    if form.error.is_some() {
        f.render_widget(
            Paragraph::new(Line::styled(format!(" › {}", s.submit), submit_style)),
            Rect { x: inner.x, y: by.saturating_sub(1), width: inner.width, height: 1 },
        );
    }
}

fn line_with_cursor(input: &crate::app::LineInput, th: &Theme, focused: bool) -> Line<'static> {
    let chars: Vec<char> = input.text.chars().collect();
    let before: String = chars.iter().take(input.cursor).collect();
    let at: String = chars.get(input.cursor).map(|c| c.to_string()).unwrap_or_else(|| " ".into());
    let after: String = chars.iter().skip(input.cursor + 1).collect();
    let cursor = if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
    Line::from(vec![Span::styled("› ", th.accent), Span::raw(before), Span::styled(at, cursor), Span::raw(after)])
}

fn masked_line_with_cursor(input: &crate::app::LineInput, th: &Theme, focused: bool) -> Line<'static> {
    if input.text.is_empty() {
        return line_with_cursor(input, th, focused);
    }
    let count = input.text.chars().count();
    let before = "•".repeat(input.cursor.min(count));
    let at = if input.cursor < count { "•" } else { " " };
    let after = "•".repeat(count.saturating_sub(input.cursor + 1));
    let cursor = if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
    Line::from(vec![Span::styled("› ", th.accent), Span::raw(before), Span::styled(at, cursor), Span::raw(after)])
}

fn valid_tagid(raw: &str) -> bool {
    (1..=10).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn validate_pro_key(raw: &str) -> std::result::Result<Option<String>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lower = trimmed.to_ascii_lowercase();
    let Some(hex) = lower.strip_prefix("fwpn_") else { return Err(()) };
    if hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) { Ok(Some(lower)) } else { Err(()) }
}

fn validate_notify_key(raw: &str) -> std::result::Result<Option<String>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.len() == 32 && lower.bytes().all(|b| b.is_ascii_hexdigit()) { Ok(Some(lower)) } else { Err(()) }
}

fn current_session_pro_key() -> Option<String> {
    if fw_core::mcp::has_pro_key_override() {
        return fw_core::mcp::default_pro_key();
    }
    std::env::var("FOURWORDS_PRO_KEY").ok().or_else(|| std::env::var("FOURWORDS_PROKEYNOTIFY").ok()).filter(|v| !v.trim().is_empty())
}

fn current_session_notify_key() -> Option<String> {
    if fw_core::mcp::has_notify_override() {
        return fw_core::mcp::default_notify();
    }
    std::env::var("FOURWORDS_NOTIFY_KEY").ok().filter(|v| !v.trim().is_empty())
}

fn draw_viewer(f: &mut Frame, hub: &mut Hub, area: Rect) {
    let th = hub.theme.clone();
    let s = hub.s();
    let lang = hub.lang;
    let Screen::Viewer(v) = &mut hub.screen else { return };
    let status = if v.error {
        s.error
    } else if v.reveal {
        s.credentials_visible
    } else {
        s.response
    };
    let b = block(&th, &format!("{status} · {}", v.title), true);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let key = (v.reveal, lang);
    if v.text_cache.as_ref().map(|(r, l, _)| (*r, *l)) != Some(key) {
        let raw = match &v.value {
            Value::String(text) if v.error || v.value.as_str().is_some() => text.clone(),
            other => json_masked(other, v.reveal, lang),
        };
        let clean = text_safe(&if v.error { fw_core::sanitize::mask_secrets(&raw, lang) } else { raw });
        let lines: Vec<String> = clean.split('\n').flat_map(|l| wrap(l, inner.width as usize - 2)).collect();
        v.text_cache = Some((v.reveal, lang, lines));
    }
    let lines = v.text_cache.as_ref().map(|c| c.2.clone()).unwrap_or_default();
    let h = inner.height as usize;
    v.scroll = v.scroll.min(lines.len().saturating_sub(h));
    let mut shown: Vec<Line> = Vec::new();
    if let Some(link) = public_link(&v.value) {
        shown.push(Line::styled(format!(" {}", clean_line(&link)), th.ok));
    }
    let room = h.saturating_sub(shown.len());
    shown.extend(lines.iter().skip(v.scroll).take(room).map(|l| Line::raw(format!(" {l}"))));
    f.render_widget(Paragraph::new(shown), inner);
}

fn tool_json_skeleton(tool: &Value) -> String {
    let mut map = serde_json::Map::new();
    let req: Vec<&str> = tool
        .pointer("/inputSchema/required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(props) = tool.pointer("/inputSchema/properties").and_then(Value::as_object) {
        for key in req {
            let val = match props.get(key).and_then(|v| v.get("type")).and_then(Value::as_str) {
                Some("boolean") => Value::Bool(false),
                Some("number" | "integer") => serde_json::json!(0),
                _ => Value::String(String::new()),
            };
            map.insert(key.to_string(), val);
        }
    }
    serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

fn prompt_json_skeleton(prompt: &Value) -> String {
    let mut map = serde_json::Map::new();
    if let Some(args) = prompt.get("arguments").and_then(Value::as_array) {
        for arg in args {
            if let Some(name) = arg.get("name").and_then(Value::as_str)
                && arg.get("required").and_then(Value::as_bool) == Some(true)
            {
                map.insert(name.to_string(), Value::String(String::new()));
            }
        }
    }
    serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

fn draw_mcp(f: &mut Frame, hub: &Hub, area: Rect) {
    let th = &hub.theme;
    let s = hub.s();
    let Screen::Mcp(McpState { tab, tools, prompts, resources, selected }) = &hub.screen else { return };
    let active: &[Value] = match tab {
        McpTab::Tools => tools,
        McpTab::Prompts => prompts,
        McpTab::Resources => resources,
    };
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).split(area);
    let tab_spans = [
        (McpTab::Tools, format!(" {} ({}) ", s.mcp_tab_tools, tools.len())),
        (McpTab::Prompts, format!(" {} ({}) ", s.mcp_tab_prompts, prompts.len())),
        (McpTab::Resources, format!(" {} ({}) ", s.mcp_tab_resources, resources.len())),
    ]
    .into_iter()
    .flat_map(|(t, label)| {
        let style = if t == *tab { th.selected } else { th.dim };
        [Span::styled(label, style), Span::raw(" ")]
    })
    .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(Line::from(tab_spans)), rows[0]);

    let wide = rows[1].width >= 82;
    let cols = if wide {
        Layout::horizontal([Constraint::Length(38), Constraint::Min(20)]).split(rows[1])
    } else {
        Layout::horizontal([Constraint::Min(10)]).split(rows[1])
    };
    let b = block(th, &fmt(s.mcp_tools, &[("n", &active.len().to_string())]), true);
    let inner = b.inner(cols[0]);
    f.render_widget(b, cols[0]);
    let h = inner.height as usize;
    let sel = (*selected).min(active.len().saturating_sub(1));
    let skip = sel.saturating_sub(h.saturating_sub(1));
    let lines: Vec<Line> = if active.is_empty() {
        vec![Line::styled(format!(" {}", s.mcp_empty), th.dim)]
    } else {
        active
            .iter()
            .enumerate()
            .skip(skip)
            .take(h)
            .map(|(i, t)| {
                let name = clean_line(
                    t.get("name").or_else(|| t.get("uri")).or_else(|| t.get("uriTemplate")).and_then(Value::as_str).unwrap_or("?"),
                );
                let text =
                    format!(" {} {}", if i == sel { "›" } else { " " }, clip_text(&name, (inner.width as usize).saturating_sub(4), "…"));
                Line::styled(text, if i == sel { th.selected } else { th.text })
            })
            .collect()
    };
    f.render_widget(Paragraph::new(lines), inner);
    if wide {
        let db = block(th, s.details, false);
        let dinner = db.inner(cols[1]);
        f.render_widget(db, cols[1]);
        if let Some(item) = active.get(sel) {
            let title = clean_line(
                item.get("title")
                    .or_else(|| item.get("name"))
                    .or_else(|| item.get("uri"))
                    .or_else(|| item.get("uriTemplate"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let desc = clean_line(item.get("description").and_then(Value::as_str).unwrap_or(""));
            let mut dlines = vec![Line::styled(format!(" {title}"), th.accent), Line::default()];
            let dw = (dinner.width as usize).saturating_sub(2).max(10);
            for row in wrap(&desc, dw).into_iter().take(12) {
                dlines.push(Line::raw(format!(" {row}")));
            }
            if let Some(uri) = item.get("uri").or_else(|| item.get("uriTemplate")).and_then(Value::as_str) {
                dlines.push(Line::default());
                let prefix = if item.get("uriTemplate").is_some() { format!("{}: ", s.mcp_template_label) } else { String::new() };
                dlines.push(Line::styled(format!(" {prefix}{}", clip_text(&clean_line(uri), dw, "…")), th.dim));
            }
            if let Some(props) = item.pointer("/inputSchema/properties").and_then(Value::as_object) {
                let keys: Vec<&str> = props.keys().map(String::as_str).collect();
                dlines.push(Line::default());
                for row in wrap(&format!("params: {}", keys.join(", ")), dw) {
                    dlines.push(Line::styled(format!(" {row}"), th.dim));
                }
            }
            if let Some(args) = item.get("arguments").and_then(Value::as_array) {
                let keys: Vec<String> = args
                    .iter()
                    .filter_map(|a| {
                        let n = a.get("name").and_then(Value::as_str)?;
                        let req = a.get("required").and_then(Value::as_bool) == Some(true);
                        Some(if req { format!("{n}*") } else { n.to_string() })
                    })
                    .collect();
                dlines.push(Line::default());
                for row in wrap(&format!("args: {}", keys.join(", ")), dw) {
                    dlines.push(Line::styled(format!(" {row}"), th.dim));
                }
            }
            f.render_widget(Paragraph::new(dlines), dinner);
        }
    }
    let _ = Clear;
}

/// Runs the home screen until the user opens a room or quits.
pub async fn run_hub(exec: Exec) -> Result<HubOutcome> {
    let mut term = Term::enter(false)?;
    let (tx, mut rx) = unbounded_channel::<Msg>();
    let mut hub = Hub {
        exec,
        tx,
        theme: Theme::detect(),
        lang: fw_core::lang::resolve(),
        items: Vec::new(),
        sel: 1,
        screen: Screen::Menu,
        toast: None,
        dirty: true,
        quit: None,
        raw_out: Vec::new(),
        viewer_act: None,
        mcp_cache: None,
        busy_back_to_mcp: false,
        uninstalled: false,
        pending_room_tagid: None,
    };
    hub.rebuild();
    let (key_tx, mut key_rx) = unbounded_channel();
    let input = term::spawn_input(key_tx);
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let signal = term::wait_for_signal();
    tokio::pin!(signal);
    loop {
        if hub.dirty {
            for raw in hub.raw_out.drain(..) {
                term.write_raw(&raw);
            }
            if term.terminal.draw(|frame| draw(frame, &mut hub)).is_err() {
                break;
            }
            hub.dirty = false;
        }
        tokio::select! {
            ev = key_rx.recv() => match ev {
                Some(ev) => match ev {
                    CtEvent::Key(k) if k.kind != KeyEventKind::Release => hub.key(k),
                    CtEvent::Paste(text) => {
                        if let Screen::Form(form) = &mut hub.screen {
                            let last = form.fields.len();
                            if form.focus < last {
                                let f = &mut form.fields[form.focus];
                                let clean = fw_core::sanitize::doc_safe(&text);
                                match f.kind {
                                    Kind::Multi => { f.area.insert_str(clean); }
                                    Kind::Line => f.line.insert_str(clean.trim()),
                                    Kind::Toggle => {}
                                }
                            }
                        }
                        hub.dirty = true;
                    }
                    CtEvent::Resize(..) => hub.dirty = true,
                    _ => {}
                },
                None => break,
            },
            Some(msg) = rx.recv() => hub.on_msg(msg),
            _ = tick.tick() => {
                if hub.toast.as_ref().is_some_and(|(_, t)| *t <= std::time::Instant::now()) {
                    hub.toast = None;
                    hub.dirty = true;
                }
            }
            _ = &mut signal => break,
        }
        if let Some(outcome) = hub.quit.take() {
            input.stop().await;
            return Ok(outcome);
        }
    }
    input.stop().await;
    Ok(HubOutcome::Quit)
}
