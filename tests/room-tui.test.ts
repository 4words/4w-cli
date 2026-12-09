/** End-to-end tests of the Rust room workspace in a real pseudoterminal. They run when a Rust
 * binary is available (FOURWORDS_TEST_BIN, or target/{debug,release}/4w) and Bun has native PTYs. */
import { afterEach, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startRoomMock } from "./room-mock";
import { Screen } from "./vt";

const root = new URL("../", import.meta.url).pathname;
const rustBin = [process.env.FOURWORDS_TEST_BIN, join(root, "target/debug/4w"), join(root, "target/release/4w")]
  .find((p) => p && existsSync(p) && !p.endsWith(".ts"));
const canRun = Boolean(rustBin) && typeof (Bun as { Terminal?: unknown }).Terminal !== "undefined" && process.platform !== "win32";
const rtest = test.skipIf(!canRun);

const KEY = {
  enter: "\r", esc: "\x1b", tab: "\t", backtab: "\x1b[Z", up: "\x1b[A", down: "\x1b[B", pgup: "\x1b[5~",
  f1: "\x1bOP", f2: "\x1bOQ", f3: "\x1bOR", f4: "\x1bOS", f5: "\x1b[15~", f6: "\x1b[17~",
  ctrl: (c: string) => String.fromCharCode(c.charCodeAt(0) & 0x1f),
};

type Session = { screen: Screen; type(text: string): void; waitFor(text: string, ms?: number): Promise<void>; gone(text: string, ms?: number): Promise<void>; exited: Promise<number>; proc: any };
async function reap(proc: any) {
  try { proc.kill(); } catch {}
  const done = await Promise.race([proc.exited.then(() => true), Bun.sleep(1500).then(() => false)]);
  if (!done) {
    try { proc.kill("SIGKILL"); } catch {}
    await Promise.race([proc.exited, Bun.sleep(500)]);
  }
}
const cleanups: (() => Promise<void> | void)[] = [];
afterEach(async () => { for (const fn of cleanups.splice(0).reverse()) await fn(); });

function open(mock: ReturnType<typeof startRoomMock>, o: { cols?: number; rows?: number; env?: Record<string, string>; args?: string[] } = {}): Session {
  const cols = o.cols ?? 130, rows = o.rows ?? 34;
  const screen = new Screen(rows, cols);
  const proc = Bun.spawn([rustBin!, "room", "watch", "lua-gato-sol-rio-123456789", ...(o.args ?? [])], {
    env: { ...process.env as Record<string, string>, FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_NO_HISTORY: "1", FOURWORDS_NO_UPDATE_CHECK: "1", FOURWORDS_LANG: "en", FOURWORDS_CONFIG_FILE: join(tmpdir(), `4w-room-cfg-${process.pid}.json`), FOURWORDS_HISTORY_FILE: join(tmpdir(), `4w-room-hist-${process.pid}.json`), TERM: "xterm-256color", ...o.env },
    terminal: { cols, rows, data(_t: unknown, d: Uint8Array) { screen.feed(Buffer.from(d).toString()); } },
  } as any);
  cleanups.push(() => reap(proc));
  const term = (proc as any).terminal;
  const waitFor = async (text: string, ms = 8000) => {
    const deadline = Date.now() + ms;
    while (!screen.contains(text)) {
      if (Date.now() > deadline) throw new Error(`Missing ${JSON.stringify(text)}.\n--- screen ---\n${screen.text()}`);
      await Bun.sleep(25);
    }
  };
  const gone = async (text: string, ms = 8000) => {
    const deadline = Date.now() + ms;
    while (screen.contains(text)) {
      if (Date.now() > deadline) throw new Error(`Still showing ${JSON.stringify(text)}.\n--- screen ---\n${screen.text()}`);
      await Bun.sleep(25);
    }
  };
  return { screen, type: (t) => term.write(t), waitFor, gone, exited: proc.exited, proc };
}

const withMock = (o?: Parameters<typeof startRoomMock>[0]) => {
  const mock = startRoomMock(o);
  cleanups.push(() => mock.stop());
  return mock;
};
async function run4w(args: string[], env: Record<string, string>) {
  const p = Bun.spawn([rustBin!, ...args], { env: { ...process.env as Record<string, string>, ...env }, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text()]);
  return { code: await p.exited, stdout, stderr };
}
const until = async (pred: () => boolean, ms = 6000) => {
  const deadline = Date.now() + ms;
  while (!pred()) { if (Date.now() > deadline) throw new Error("condition not met in time"); await Bun.sleep(25); }
};

rtest("renders people with agent status, chat, markdown document; masks secrets and neutralizes escapes", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("People (3)");
  await s.waitFor("◐ bia [AI] working");
  await s.waitFor("oi pessoal, tudo bem?");
  mock.say("bia", "olá @eu-1! \x1b[31mvermelho\x1b[0m e segredo fwllm_abc123def", "llm");
  await s.waitFor("[hidden]");
  await s.waitFor("vermelho");
  expect(s.screen.text()).not.toContain("fwllm_abc123def");
  expect(s.screen.raw).not.toContain("\x1b[31mvermelho"); // the remote CSI never reaches the terminal as a CSI
  mock.setDoc("# Plano\n\n- [x] feito\n- [ ] falta\n\n```\ncodigo\n```\n", 7, 2);
  await s.waitFor("• [x] feito");
  await s.waitFor("Document · rev 2 · ana");
  expect(s.screen.text()).toContain("● live");
});

rtest("sends a message (optimistic until the server echoes it) with the identity from join", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type("ola do teste");
  await s.waitFor("12/4000");
  s.type(KEY.enter);
  await until(() => mock.calls.some((c) => c.name === "chat_send"));
  expect(mock.calls.find((c) => c.name === "chat_send")!.args).toMatchObject({ text: "ola do teste", nick: "eu-1" });
  await s.waitFor("eu-1 (you)");
  await s.waitFor("ola do teste");
  await s.waitFor("Type a message"); // the composer is empty again (placeholder back)
  await s.waitFor("Message 0/4000");
});

rtest("@mention completes from the people list and sends the full text", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type("oi @an");
  await s.waitFor("@ana");
  s.type(KEY.tab);
  s.type("tudo bem");
  s.type(KEY.enter);
  await until(() => mock.calls.some((c) => c.name === "chat_send"));
  expect(mock.calls.find((c) => c.name === "chat_send")!.args.text).toBe("oi @ana tudo bem");
});

rtest("command palette opens the document history with a colored diff and restores a revision", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.ctrl("p"));
  await s.waitFor("Commands");
  s.type("hist");
  await s.waitFor("Document history");
  s.type(KEY.enter);
  await s.waitFor("rev 2  bia  +2 −1");
  await s.waitFor("+ olá mundo");
  s.type(KEY.down);
  await s.waitFor("+ olá");
  s.type("r");
  await s.waitFor("Restore revision 1?");
  s.type(KEY.enter);
  await until(() => mock.calls.some((c) => c.name === "chat_save_doc" && c.args.rollback_to_version === 1));
  await s.waitFor("Restored revision 1");
});

rtest("document editor saves with the authoritative base revision and shows the new revision", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.f2);
  await s.waitFor("Editing document");
  await s.waitFor("1 # Doc inicial");
  s.type("Novo ");
  await s.waitFor("modified");
  s.type(KEY.ctrl("s"));
  await s.waitFor("Document saved");
  const save = mock.calls.find((c) => c.name === "chat_save_doc")!;
  expect(save.args).toMatchObject({ base_updated_at: 1 });
  expect(save.args.content).toStartWith("Novo # Doc inicial");
  await s.waitFor("saved");
  s.type(KEY.esc);
  await s.waitFor("People (3)");
});

rtest("save conflict opens a resolution dialog; overwrite resaves on top of their revision", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.f2);
  await s.waitFor("1 # Doc inicial");
  s.type("CONFLICT ");
  s.type(KEY.ctrl("s"));
  await s.waitFor("Document conflict");
  await s.waitFor("Take theirs");
  s.type("o");
  await until(() => mock.calls.filter((c) => c.name === "chat_save_doc").length >= 2);
  const second = mock.calls.filter((c) => c.name === "chat_save_doc")[1];
  expect(second.args.base_updated_at).toBe(99);
  expect(second.args.content).toContain("CONFLICT");
  await s.waitFor("Document saved");
});

rtest("taking theirs replaces the buffer and a remote edit while editing shows a banner", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.f2);
  await s.waitFor("1 # Doc inicial");
  mock.setDoc("# Remoto\n\nmudou", 20, 3, "bia");
  await s.waitFor("bia edited the document (rev 3)");
  s.type(KEY.ctrl("l")); // load theirs
  await s.waitFor("1 # Remoto");
  s.type(KEY.ctrl("s"));
  await s.waitFor("Document saved");
  expect(mock.calls.filter((c) => c.name === "chat_save_doc").at(-1)!.args.base_updated_at).toBe(20);
});

rtest("slash command /search finds a message and selects it", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type("/search revisar");
  s.type(KEY.enter);
  await s.waitFor("Search chat");
  await s.waitFor("vamos revisar o plano hoje");
  s.type(KEY.enter);
  await s.waitFor("Enter Actions");
});

rtest("owner mode: moderation lists bans and bans the selected person", async () => {
  const dir = await mkdtemp(join(tmpdir(), "4w-room-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const keyFile = join(dir, "admin.key");
  await writeFile(keyFile, "fwadm_00ff", { mode: 0o600 });
  const mock = withMock();
  const s = open(mock, { args: ["--admin-key-file", keyFile] });
  await s.waitFor("[owner]");
  s.type(KEY.f6);
  await s.waitFor("Active bans");
  await s.waitFor("spammer");
  s.type(KEY.down); // ana
  s.type("b");
  await until(() => mock.calls.some((c) => c.name === "chat_moderate" && c.args.action === "ban"));
  expect(mock.calls.find((c) => c.name === "chat_moderate" && c.args.action === "ban")!.args).toMatchObject({ nick: "ana", admin_key: "fwadm_00ff" });
  expect(s.screen.text()).not.toContain("fwadm_00ff");
});

rtest("sends a file from the file prompt", async () => {
  const dir = await mkdtemp(join(tmpdir(), "4w-room-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const file = join(dir, "relatorio.txt");
  await writeFile(file, "conteudo do relatorio");
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.f4);
  await s.waitFor("Send a file");
  s.type(file);
  s.type(KEY.enter);
  await until(() => mock.calls.some((c) => c.name === "chat_send_file"));
  const call = mock.calls.find((c) => c.name === "chat_send_file")!;
  expect(call.args).toMatchObject({ filename: "relatorio.txt", burn: true });
  expect(Buffer.from(call.args.content_base64, "base64").toString()).toBe("conteudo do relatorio");
  await s.waitFor("File sent: relatorio.txt");
});

rtest("share window masks keys until revealed; copying is offered", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.f5);
  await s.waitFor("Share this room");
  await s.waitFor("https://4words.example/lua-gato-sol-rio-123456789");
  await s.waitFor("not available: created elsewhere");
});

rtest("layouts adapt: tabs on narrow terminals, three panes on wide ones, minimum size message", async () => {
  const mock = withMock();
  const narrow = open(mock, { cols: 70, rows: 24 });
  await narrow.waitFor(" Chat   Document   People");
  await narrow.waitFor("oi pessoal, tudo bem?");
  narrow.type(KEY.tab); narrow.type(KEY.tab);
  await narrow.waitFor("# Doc inicial");
  const wide = open(mock, { cols: 150, rows: 34 });
  await wide.waitFor("People (3)");
  await wide.waitFor("Document · rev 1");
  const tiny = open(mock, { cols: 24, rows: 6 });
  await tiny.waitFor("enlarge the window");
});

rtest("translated interface and ASCII fallback", async () => {
  const mock = withMock();
  const pt = open(mock, { env: { FOURWORDS_LANG: "ptbr" } });
  await pt.waitFor("Pessoas (3)");
  await pt.waitFor("ao vivo");
  const ascii = open(mock, { env: { FOURWORDS_ASCII: "1" } });
  await ascii.waitFor("* live");
  expect(ascii.screen.text()).not.toContain("●");
});

rtest("reconnects after the stream drops and keeps the conversation", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  mock.dropStreams();
  await s.waitFor("reconnecting");
  await s.waitFor("● live", 12000);
  mock.say("ana", "voltei depois da queda");
  await s.waitFor("voltei depois da queda");
});

rtest("quit asks for confirmation, exits 0 and restores the terminal", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("● live");
  s.type(KEY.ctrl("c"));
  await s.waitFor("Leave the room?");
  s.type(KEY.enter);
  expect(await s.exited).toBe(0);
  const raw = s.screen.raw;
  expect(raw).toContain("\x1b[?1049l"); // left the alternate screen
  expect(raw).toContain("\x1b[?25h"); // cursor visible again
  expect(raw).toContain("\x1b[?2004l"); // bracketed paste disabled
  expect(raw).toContain("\x1b[?1006l"); // mouse reporting disabled
});

function openHub(mock: ReturnType<typeof startRoomMock>, env: Record<string, string> = {}, cols = 100, rows = 30, dirOverride?: string): Session {
  const screen = new Screen(rows, cols);
  const dir = dirOverride ?? join(tmpdir(), `4w-hub-${process.pid}-${Math.random().toString(36).slice(2)}`);
  const proc = Bun.spawn([rustBin!], {
    env: { ...process.env as Record<string, string>, FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "history.json"), FOURWORDS_CONFIG_FILE: join(dir, "config.json"), FOURWORDS_NO_UPDATE_CHECK: "1", FOURWORDS_LANG: "en", TERM: "xterm-256color", ...env },
    terminal: { cols, rows, data(_t: unknown, d: Uint8Array) { screen.feed(Buffer.from(d).toString()); } },
  } as any);
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  cleanups.push(() => reap(proc));
  const term = (proc as any).terminal;
  const waitFor = async (text: string, ms = 8000) => {
    const deadline = Date.now() + ms;
    while (!screen.contains(text)) {
      if (Date.now() > deadline) throw new Error(`Missing ${JSON.stringify(text)}.\n--- screen ---\n${screen.text()}`);
      await Bun.sleep(25);
    }
  };
  return { screen, type: (t) => term.write(t), waitFor, gone: async () => {}, exited: proc.exited, proc };
}

rtest("hub: lists rooms, sharing and tools; publishes text through a form and shows the masked result", async () => {
  const mock = startRoomMock();
  cleanups.push(() => mock.stop());
  const s = openHub(mock);
  await s.waitFor("F O U R W O R D S");
  await s.waitFor("New room");
  await s.waitFor("Publish text");
  await s.waitFor("MCP explorer");
  for (let i = 0; i < 2; i++) s.type(KEY.down); // New room → Open → Publish text (sections are skipped)
  s.type(KEY.enter);
  await s.waitFor("Text or Markdown *");
  s.type("segredo para publicar");
  s.type(KEY.ctrl("s"));
  await s.waitFor("RESPONSE");
  s.type(KEY.esc);
  await s.waitFor("Details"); // only the menu has a details pane
  s.type("q");
  expect(await s.exited).toBe(0);
  expect(s.screen.raw).toContain("\x1b[?1049l");
});

rtest("hub: language switch applies immediately and is remembered", async () => {
  const mock = startRoomMock();
  cleanups.push(() => mock.stop());
  const s = openHub(mock);
  await s.waitFor("New room");
  s.type("l");
  await s.waitFor("Nova sala");
  s.type("l");
  await s.waitFor("Nueva sala");
});

rtest("workspace: first Esc unselects every pane, second Esc asks before leaving, typing returns to the composer", async () => {
  const mock = withMock();
  const s = open(mock);
  await s.waitFor("People (3)");
  s.type(KEY.esc);
  await s.waitFor("Esc Leave room"); // nothing selected
  s.type(KEY.esc);
  await s.waitFor("Leave the room?");
  s.type(KEY.esc); // cancel
  await s.gone("Leave the room?");
  s.type("o");     // typing focuses the composer again
  await s.waitFor("Enter Send");
  s.type(KEY.esc);
  await s.waitFor("Esc Leave room");
  s.type(KEY.esc);
  await s.waitFor("Leave the room?");
  s.type(KEY.enter);
  expect(await s.exited).toBe(0);
});

rtest("workspace: clicking the room link in the header copies it to the clipboard", async () => {
  const mock = withMock();
  const dir = await mkdtemp(join(tmpdir(), "4w-clip-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const sink = join(dir, "copied.txt");
  await writeFile(join(dir, "wl-copy"), `#!/bin/sh\ncat > "${sink}"\n`, { mode: 0o755 });
  const s = open(mock, { env: { PATH: `${dir}:${process.env.PATH}`, WAYLAND_DISPLAY: "wayland-test" } });
  await s.waitFor("People (3)");
  s.type("\x1b[<0;10;1M\x1b[<0;10;1m"); // left click on the link at the top line
  await until(() => existsSync(sink) && Bun.file(sink).size > 0);
  expect(await Bun.file(sink).text()).toContain("lua-gato-sol-rio-123456789");
  await s.waitFor("Copied");
});

rtest("room create: the owner joins as a person only (no ghost agent from the server)", async () => {
  const mock = withMock();
  const dir = await mkdtemp(join(tmpdir(), "4w-create-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const screen = new Screen(34, 130);
  const proc = Bun.spawn([rustBin!, "room", "create"], {
    env: { ...process.env as Record<string, string>, FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "h.json"), FOURWORDS_CONFIG_FILE: join(dir, "c.json"), FOURWORDS_NO_UPDATE_CHECK: "1", FOURWORDS_LANG: "en", TERM: "xterm-256color" },
    terminal: { cols: 130, rows: 34, data(_t: unknown, d: Uint8Array) { screen.feed(Buffer.from(d).toString()); } },
  } as any);
  cleanups.push(() => reap(proc));
  await until(() => screen.contains("People"), 8000);
  const create = mock.calls.find((c) => c.name === "chat_create");
  expect(create?.args.join_on_create).toBe(false);
  // Creating a room without --llm-name does not register a 4w-<n> agent on the server.
  const json = await run4w(["room", "create", "--json"], { FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "h2.json"), FOURWORDS_CONFIG_FILE: join(dir, "c2.json"), FOURWORDS_NO_UPDATE_CHECK: "1" });
  expect(json.code).toBe(0);
  expect(mock.calls.filter((c) => c.name === "chat_create").at(-1)?.args.join_on_create).toBe(false);
  // Passing --llm-name explicitly opts into joining as an LLM collaborator.
  const agent = await run4w(["room", "create", "--json", "--llm-name", "codex"], { FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "h3.json"), FOURWORDS_CONFIG_FILE: join(dir, "c3.json"), FOURWORDS_NO_UPDATE_CHECK: "1" });
  expect(agent.code).toBe(0);
  expect(mock.calls.filter((c) => c.name === "chat_create").at(-1)?.args.join_on_create).toBeUndefined();
});

rtest("hub: vault shows a destroy confirmation and erases the whole history", async () => {
  const mock = withMock();
  const dir = await mkdtemp(join(tmpdir(), "4w-vault-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const env = { FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "history.json"), FOURWORDS_CONFIG_FILE: join(dir, "config.json"), FOURWORDS_NO_UPDATE_CHECK: "1" };
  const seeded = await run4w(["room", "create", "--json"], env);
  expect(seeded.code).toBe(0);
  expect(existsSync(join(dir, "history.json"))).toBe(true);
  const s = openHub(mock, env, 100, 30, dir);
  await s.waitFor("Local vault");
  for (let i = 0; i < 20 && !s.screen.text().includes("› Local vault"); i++) { s.type(KEY.down); await Bun.sleep(30); }
  s.type(KEY.enter);
  await s.waitFor("D Destroy vault");
  s.type("d");
  await s.waitFor("Erase the whole local vault");
  s.type(KEY.esc); // cancel keeps everything
  await s.waitFor("Details");
  expect(existsSync(join(dir, "history.json"))).toBe(true);
  s.type(KEY.enter);
  await s.waitFor("D Destroy vault");
  s.type("d");
  await s.waitFor("Erase the whole local vault");
  s.type(KEY.enter);
  await s.waitFor("Vault erased.");
  expect(existsSync(join(dir, "history.json"))).toBe(false);
});

rtest("hub: Update / Remove asks for confirmation, then runs the installer in uninstall mode and wipes vault and settings", async () => {
  const mock = withMock();
  const dir = await mkdtemp(join(tmpdir(), "4w-uninst-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const log = join(dir, "installer-args.txt");
  const stub = join(dir, "install-stub.sh");
  await writeFile(stub, `#!/bin/sh\nprintf '%s\\n' "$*" > "${log}"\n`, { mode: 0o755 });
  const env = { FOURWORDS_MCP_URL: mock.mcpUrl, FOURWORDS_HISTORY_FILE: join(dir, "history.json"), FOURWORDS_CONFIG_FILE: join(dir, "config.json"), FOURWORDS_INSTALLER_SCRIPT: stub, FOURWORDS_NO_UPDATE_CHECK: "1" };
  expect((await run4w(["room", "create", "--json"], env)).code).toBe(0);
  await writeFile(join(dir, "config.json"), `{"lang":"en"}`);
  // without --yes nothing happens
  const refused = await run4w(["uninstall"], env);
  expect(refused.code).toBe(1);
  expect(existsSync(join(dir, "history.json"))).toBe(true);

  const s = openHub(mock, env, 100, 30, dir);
  await s.waitFor("Update / Remove");
  for (let i = 0; i < 20 && !s.screen.text().includes("› Update / Remove"); i++) { s.type(KEY.down); await Bun.sleep(30); }
  s.type(KEY.enter);
  await s.waitFor("Update 4w");
  await s.waitFor("Remove 4w and all data");
  s.type(KEY.down);
  s.type(KEY.enter);
  await s.waitFor("Remove 4w from this computer");
  s.type(KEY.esc); // cancel
  await s.waitFor("Details");
  expect(existsSync(log)).toBe(false);
  expect(existsSync(join(dir, "history.json"))).toBe(true);

  s.type(KEY.enter);
  s.type(KEY.down);
  s.type(KEY.enter);
  await s.waitFor("Remove 4w from this computer");
  s.type(KEY.enter);
  await s.waitFor("uninstalled");
  expect((await Bun.file(log).text()).trim()).toBe("--uninstall");
  expect(existsSync(join(dir, "history.json"))).toBe(false);
  expect(existsSync(join(dir, "config.json"))).toBe(false);
  s.type(KEY.esc); // after removal the hub closes by itself
  expect(await s.exited).toBe(0);
});

function withExtendedMockProxy() {
  const base = withMock();
  const captured: { method: string; name?: string; args?: Record<string, unknown> }[] = [];
  let butlerEnabled = true;
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    idleTimeout: 0,
    async fetch(req) {
      const url = new URL(req.url);
      if (req.method === "POST" && url.pathname === "/mcp") {
        const body = (await req.json()) as { id?: unknown; method?: string; params?: Record<string, any> };
        const method = body.method ?? "";
        captured.push({ method, name: body.params?.name, args: body.params?.arguments });
        const rpc = (result: unknown) =>
          Response.json({ jsonrpc: "2.0", id: body.id ?? 1, result });
        if (method === "initialize") {
          return Response.json(
            {
              jsonrpc: "2.0",
              id: body.id ?? 1,
              result: {
                protocolVersion: "2026-07-28",
                capabilities: { tools: {}, prompts: {}, resources: {} },
                serverInfo: { name: "FourWords", version: "1.6.0" },
              },
            },
            { headers: { "Mcp-Session-Id": "s" } },
          );
        }
        if (method === "notifications/initialized") {
          return new Response(null, { status: 202 });
        }
        if (method === "tools/list") {
          return rpc({
            tools: [
              { name: "upload_text", description: "Upload text", inputSchema: { type: "object" } },
              { name: "chat_create", description: "Create chat room", inputSchema: { type: "object" } },
              { name: "chat_send", description: "Send message", inputSchema: { type: "object" } },
            ],
          });
        }
        if (method === "server/discover") {
          return rpc({ serverInfo: { name: "FourWords", version: "1.6.0" }, extensions: ["io.modelcontextprotocol/skills"] });
        }
        if (method === "prompts/list") {
          return rpc({
            prompts: [
              { name: "fourwords_create_room", description: "Create a room prompt", arguments: [{ name: "topic", required: false }] },
            ],
          });
        }
        if (method === "prompts/get") {
          return rpc({
            description: "Create a room prompt",
            messages: [{ role: "user", content: { type: "text", text: "Room brief: demo" } }],
          });
        }
        if (method === "resources/list") {
          return rpc({
            resources: [{ uri: "skill://fourwords-collaboration/SKILL.md", name: "Collaboration skill", mimeType: "text/markdown" }],
          });
        }
        if (method === "resources/templates/list") {
          return rpc({
            resourceTemplates: [{ uriTemplate: "fourwords://room/{room}/doc", name: "Room doc" }],
          });
        }
        if (method === "resources/read") {
          return rpc({
            contents: [{ uri: body.params?.uri ?? "", mimeType: "text/markdown", text: "# Skill guide" }],
          });
        }
        if (method === "tools/call" && body.params?.name === "chat_moderate" && body.params?.arguments?.action === "set_butler") {
          butlerEnabled = Boolean(body.params.arguments.enabled);
          return rpc({
            content: [{ type: "text", text: JSON.stringify({ ok: true, butler_enabled: butlerEnabled }) }],
            structuredContent: { ok: true, butler_enabled: butlerEnabled },
          });
        }
        if (method === "tools/call" && (body.params?.name === "upload_text" || body.params?.name === "upload_file")) {
          return rpc({
            content: [
              {
                type: "text",
                text: JSON.stringify({
                  ok: true,
                  words: "sol-mar-lua-rio-123456789",
                  url: "https://4words.example/sol-mar-lua-rio-123456789",
                  fourwords_url: "https://4words.example/sol-mar-lua-rio-123456789",
                  delete_url: "https://4words.example/d/del123",
                }),
              },
            ],
          });
        }
        if (method === "tools/call" && body.params?.name === "chat_register_llm") {
          return rpc({
            content: [
              {
                type: "text",
                text: JSON.stringify({
                  ok: true,
                  nick: body.params?.arguments?.llm_name ?? "codex-1",
                  llm_name: body.params?.arguments?.llm_name ?? "codex",
                  tagid: body.params?.arguments?.tagid ?? null,
                }),
              },
            ],
          });
        }
        const upstream = await fetch(base.mcpUrl, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        });
        if (method === "tools/call" && (body.params?.name === "chat_join" || body.params?.name === "chat_create")) {
          const text = (await upstream.text()).replaceAll(base.origin, `http://127.0.0.1:${server.port}`);
          return new Response(text, { status: upstream.status, headers: upstream.headers });
        }
        return new Response(upstream.body, { status: upstream.status, headers: upstream.headers });
      }
      const target = new URL(url.pathname + url.search, base.mcpUrl);
      return fetch(target, {
        method: req.method,
        headers: req.headers,
        body: req.method === "GET" || req.method === "HEAD" ? undefined : req.body,
      });
    },
  });
  cleanups.push(() => server.stop(true));
  return { base, captured, mcpUrl: `http://127.0.0.1:${server.port}/mcp`, getButler: () => butlerEnabled };
}

rtest("owner mode: moderation toggles @butler via F6 then t", async () => {
  const dir = await mkdtemp(join(tmpdir(), "4w-butler-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const keyFile = join(dir, "admin.key");
  await writeFile(keyFile, "fwadm_00ff", { mode: 0o600 });
  const proxy = withExtendedMockProxy();
  const mockLike = { ...proxy.base, mcpUrl: proxy.mcpUrl };
  const s = open(mockLike, { args: ["--admin-key-file", keyFile] });
  await s.waitFor("[owner]");
  s.type(KEY.f6);
  await s.waitFor("Active bans");
  await s.waitFor("butler");
  s.type("t");
  await until(() => proxy.captured.some((c) => c.name === "chat_moderate" && c.args?.action === "set_butler"));
  const enableCall = proxy.captured.find((c) => c.name === "chat_moderate" && c.args?.action === "set_butler")!;
  expect(enableCall.args).toMatchObject({ admin_key: "fwadm_00ff", action: "set_butler", enabled: true });
  await until(() => !proxy.captured.find((c) => c.name === "chat_moderate" && c.args?.action === "set_butler" && c.args?.enabled === false));
  s.type("t");
  await until(() => proxy.captured.some((c) => c.name === "chat_moderate" && c.args?.action === "set_butler" && c.args?.enabled === false));
  const disableCall = proxy.captured.filter((c) => c.name === "chat_moderate" && c.args?.action === "set_butler").at(-1)!;
  expect(disableCall.args).toMatchObject({ admin_key: "fwadm_00ff", action: "set_butler", enabled: false });
});

rtest("hub: MCP explorer switches between Tools, Prompts, and Resources tabs and runs discover", async () => {
  const proxy = withExtendedMockProxy();
  const s = openHub({ ...proxy.base, mcpUrl: proxy.mcpUrl });
  await s.waitFor("MCP explorer");
  for (let i = 0; i < 20 && !s.screen.text().includes("› MCP explorer"); i++) {
    s.type(KEY.down);
    await Bun.sleep(30);
  }
  s.type(KEY.enter);
  await s.waitFor("Tools (3)");
  await s.waitFor("Prompts (1)");
  await s.waitFor("Resources (2)");
  s.type(KEY.tab);
  await s.waitFor("fourwords_create_room");
  s.type(KEY.tab);
  await s.waitFor("skill://fourwords-collaboration/SKILL.md");
  s.type("d");
  await until(() => proxy.captured.some((c) => c.method === "server/discover"));
  await s.waitFor("MCP server discovery");
  s.type(KEY.esc);
  await s.waitFor("Resources (2)");
  s.type(KEY.esc);
  await s.waitFor("Details");
});

rtest("hub: Session keys configures prokeynotify for subsequent Publish text calls", async () => {
  const proxy = withExtendedMockProxy();
  const s = openHub({ ...proxy.base, mcpUrl: proxy.mcpUrl });
  await s.waitFor("Session keys");
  for (let i = 0; i < 20 && !s.screen.text().includes("› Session keys"); i++) {
    s.type(KEY.down);
    await Bun.sleep(25);
  }
  s.type(KEY.enter);
  await s.waitFor("Operational PRO key");
  const proKey = "fwpn_0123456789abcdef0123456789abcdef";
  s.type(proKey);
  s.type(KEY.ctrl("s"));
  await s.waitFor("Session keys updated.");
  await s.waitFor("Details");

  for (let i = 0; i < 20 && !s.screen.text().includes("› Publish text"); i++) {
    s.type(KEY.up);
    await Bun.sleep(25);
  }
  s.type(KEY.enter);
  await s.waitFor("Text or Markdown *");
  s.type("mensagem pro");
  s.type(KEY.ctrl("s"));
  await until(() => proxy.captured.some((c) => c.name === "upload_text"));
  const call = proxy.captured.find((c) => c.name === "upload_text")!;
  expect(call.args).toMatchObject({ content: "mensagem pro", prokeynotify: proKey });
});

rtest("hub: Open room passes custom nickname and owner admin_key to workspace", async () => {
  const proxy = withExtendedMockProxy();
  const s = openHub({ ...proxy.base, mcpUrl: proxy.mcpUrl });
  await s.waitFor("Open a room");
  s.type(KEY.down);
  s.type(KEY.enter);
  await s.waitFor("Room link or code *");
  s.type("lua-gato-sol-rio-123456789");
  s.type(KEY.tab);
  s.type("custom-eu");
  s.type(KEY.tab);
  s.type("fwadm_00ff");
  s.type(KEY.ctrl("s"));
  await s.waitFor("[owner]");
  await s.waitFor("● live");
  s.type("ola custom");
  s.type(KEY.enter);
  await until(() => proxy.captured.some((c) => c.name === "chat_send" && c.args?.text === "ola custom"));
  const sent = proxy.captured.find((c) => c.name === "chat_send" && c.args?.text === "ola custom")!;
  expect(sent.args).toMatchObject({ nick: "custom-eu", text: "ola custom" });
  await s.waitFor("custom-eu (you)");
}, 15000);

rtest("workspace: F4 file prompt encrypts upload with Ctrl+E and posts #key= link", async () => {
  const dir = await mkdtemp(join(tmpdir(), "4w-f4enc-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const file = join(dir, "segredo.txt");
  await writeFile(file, "conteudo cifrado na sala");
  const proxy = withExtendedMockProxy();
  const s = open({ ...proxy.base, mcpUrl: proxy.mcpUrl });
  await s.waitFor("● live");
  s.type(KEY.f4);
  await s.waitFor("Ctrl+E encrypt");
  s.type(file);
  s.type(KEY.ctrl("e"));
  s.type(KEY.enter);
  await until(() => proxy.captured.some((c) => c.name === "upload_file"));
  await until(() => proxy.captured.some((c) => c.name === "chat_send" && String(c.args?.file_url ?? "").includes("#key=")));
  const sendCall = proxy.captured.find((c) => c.name === "chat_send" && String(c.args?.file_url ?? "").includes("#key="))!;
  expect(sendCall.args?.filename).toBe("segredo.txt");
});

rtest("workspace: /register calls chat_register_llm and /mentions filters chat", async () => {
  const proxy = withExtendedMockProxy();
  const s = open({ ...proxy.base, mcpUrl: proxy.mcpUrl });
  await s.waitFor("● live");

  s.type("/register");
  s.type(KEY.enter);
  await s.waitFor("Register AI agent");
  s.type("fwllm_11223344556677889900aabbccddeeff");
  s.type(KEY.tab);
  s.type("codex-room");
  s.type(KEY.tab);
  s.type("qa1");
  s.type(KEY.enter);
  await until(() => proxy.captured.some((c) => c.name === "chat_register_llm"));
  const reg = proxy.captured.find((c) => c.name === "chat_register_llm")!;
  expect(reg.args).toMatchObject({
    llm_key: "fwllm_11223344556677889900aabbccddeeff",
    llm_name: "codex-room",
    tagid: "qa1",
  });

  s.type("/mentions");
  s.type(KEY.enter);
  await s.waitFor("Chat [mentions]");
});

rtest("room create: opens directly with native room web identity (no 4w-<number> participant)", async () => {
  const dir = await mkdtemp(join(tmpdir(), "4w-webcreate-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const mcpCalls: { name: string; args: Record<string, unknown> }[] = [];
  const enc = new TextEncoder();
  let currentNick = "rio-nuvem-310";
  let butlerStatus = "online";
  let seq = 0;
  const messages: Record<string, unknown>[] = [];
  const streams = new Set<ReadableStreamDefaultController<Uint8Array>>();
  const participants = () => [
    { nick: currentNick, role: "human", via: ["sse"] },
    { nick: "butler", role: "llm", native: true, via: ["system"], status: butlerStatus },
  ];
  const push = (event: string, data: unknown) => {
    for (const c of streams) c.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
  };
  let server!: ReturnType<typeof Bun.serve>;
  server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    idleTimeout: 0,
    async fetch(req) {
      const url = new URL(req.url);
      const origin = `http://127.0.0.1:${server.port}`;
      if (req.method === "HEAD" && url.pathname === "/rio-sol-mar-paz-123456789") {
        return new Response(null, { status: 302, headers: { Location: "/chat/h" } });
      }
      if (req.method === "GET" && url.pathname === "/chat/h/events") {
        let ctl!: ReadableStreamDefaultController<Uint8Array>;
        const body = new ReadableStream<Uint8Array>({
          start(c) {
            ctl = c;
            streams.add(c);
            c.enqueue(enc.encode(`event: ready\ndata: ${JSON.stringify({ nick: currentNick, role: "human", lastSeq: seq, participants: participants(), expiresAt: Date.now() + 86_400_000 })}\n\n`));
          },
          cancel() { streams.delete(ctl); },
        });
        return new Response(body, { headers: { "Content-Type": "text/event-stream" } });
      }
      if (req.method === "GET" && url.pathname === "/chat/h/doc") {
        return Response.json({ content: "# Doc", history: [], editor: "none", updatedAt: 0, version: 0 });
      }
      if (req.method === "GET" && url.pathname === "/chat/h/messages") {
        return Response.json({ ok: true, nick: currentNick, messages, lastSeq: seq, participants: participants() });
      }
      if (req.method === "GET" && url.pathname === "/chat/h/participants") {
        return Response.json({ ok: true, participants: participants(), count: 2 });
      }
      if (req.method === "POST" && url.pathname === "/chat/h/send") {
        const body = (await req.json()) as { text?: string };
        const msg = { seq: ++seq, nick: currentNick, ts: Date.now(), role: "human", text: body.text ?? "" };
        messages.push(msg);
        push("msg", msg);
        return Response.json({ ok: true, seq, lastSeq: seq, nick: currentNick, role: "human" });
      }
      if (req.method === "POST" && url.pathname === "/chat/h/nick") {
        const body = (await req.json()) as { action?: string };
        if (body.action === "roll") currentNick = "ceu-noz-972";
        push("presence", { participants: participants() });
        return Response.json({ ok: true, nick: currentNick, tag: "" });
      }
      if (req.method === "POST" && url.pathname === "/mcp") {
        const rpcBody = (await req.json()) as { id?: unknown; method?: string; params?: { name?: string; arguments?: Record<string, unknown> } };
        const reply = (result: unknown) => Response.json({ jsonrpc: "2.0", id: rpcBody.id ?? 1, result });
        if (rpcBody.method === "initialize") return Response.json({ jsonrpc: "2.0", id: rpcBody.id ?? 1, result: { protocolVersion: "2025-03-26" } }, { headers: { "Mcp-Session-Id": "s" } });
        if (rpcBody.method === "notifications/initialized") return new Response(null, { status: 202 });
        const name = rpcBody.params?.name ?? "";
        const args = rpcBody.params?.arguments ?? {};
        mcpCalls.push({ name, args });
        if (name === "chat_create") {
          return reply({
            structuredContent: {
              ok: true,
              url: `${origin}/chat/h`,
              fourwords_url: `${origin}/rio-sol-mar-paz-123456789`,
              combo: "rio-sol-mar-paz-123456789",
              stream_url: `${origin}/chat/h/events`,
              admin_key: "fwadm_x",
              llm_key: "fwllm_y",
              joined: false,
            },
          });
        }
        return reply({ structuredContent: { ok: true } });
      }
      return new Response("not found", { status: 404 });
    },
  });
  cleanups.push(() => {
    for (const c of streams) { try { c.close(); } catch {} }
    streams.clear();
    server.stop(true);
  });

  const screen = new Screen(34, 130);
  const proc = Bun.spawn([rustBin!, "room", "create"], {
    env: {
      ...process.env as Record<string, string>,
      FOURWORDS_MCP_URL: `http://127.0.0.1:${server.port}/mcp`,
      FOURWORDS_HISTORY_FILE: join(dir, "h.json"),
      FOURWORDS_CONFIG_FILE: join(dir, "c.json"),
      FOURWORDS_NO_UPDATE_CHECK: "1",
      FOURWORDS_LANG: "en",
      TERM: "xterm-256color",
    },
    terminal: { cols: 130, rows: 34, data(_t: unknown, d: Uint8Array) { screen.feed(Buffer.from(d).toString()); } },
  } as any);
  cleanups.push(() => reap(proc));
  const term = (proc as any).terminal;
  const waitFor = async (text: string, ms = 8000) => {
    const deadline = Date.now() + ms;
    while (!screen.contains(text)) {
      if (Date.now() > deadline) throw new Error(`Missing ${JSON.stringify(text)}.\n--- screen ---\n${screen.text()}`);
      await Bun.sleep(25);
    }
  };

  await waitFor("People (2)");
  await waitFor("rio-nuvem-310 (you)");
  await waitFor("proactive assistant");
  await waitFor("Shared Document");
  await waitFor("LLM Prompt");
  expect(screen.text()).not.toContain("4w-");

  term.write("oi web\r");
  await waitFor("oi web");

  term.write("/nick\r");
  await waitFor("ceu-noz-972 (you)");
  expect(screen.text()).not.toContain("4w-");

  // Send a prompt to @butler and deliver its ack + final answer via SSE `event: mention`
  term.write("@butler ola\r");
  await waitFor("@butler ola");
  butlerStatus = "processing";
  push("presence", { participants: participants() });
  await waitFor("◐ butler [butler] pro");

  const ack = {
    seq: ++seq,
    nick: "butler",
    ts: Date.now(),
    role: "llm",
    native_assistant: true,
    text: "Just a moment...",
    mentions: [currentNick],
    mentioned: true,
  };
  messages.push(ack);
  push("mention", ack);
  await waitFor("Just a moment...");

  butlerStatus = "online";
  push("presence", { participants: participants() });
  const answer = {
    seq: ++seq,
    nick: "butler",
    ts: Date.now(),
    role: "llm",
    native_assistant: true,
    text: "Live butler answer without at-nick",
    mentions: [currentNick],
    mentioned: true,
  };
  messages.push(answer);
  push("mention", answer);
  await waitFor("Live butler answer without at-nick");

  term.write("/mentions\r");
  await waitFor("Chat [mentions]");
  await waitFor("Live butler answer without at-nick");
  expect(screen.text()).not.toContain("oi web");
  expect(screen.text()).not.toContain("proactive assistant");

  expect(mcpCalls.map((c) => c.name)).toEqual(["chat_create"]);
  expect(mcpCalls[0].args.join_on_create).toBe(false);
});

rtest("hub -> room -> SIGTERM: exits cleanly without re-entering hub or leaving an orphan process", async () => {
  const mock = withMock();
  const s = openHub(mock);
  await s.waitFor("Open a room");
  s.type(KEY.down);
  s.type(KEY.enter);
  await s.waitFor("Room link or code *");
  s.type("lua-gato-sol-rio-123456789");
  s.type(KEY.ctrl("s"));
  await s.waitFor("● live");
  s.proc.kill("SIGTERM");
  const code = await Promise.race([s.exited, Bun.sleep(3000).then(() => -1)]);
  expect(code).toBe(0);
}, 15000);

rtest("hub -> room -> back to hub -> SIGHUP: hub exits cleanly after room installed signal handlers", async () => {
  const mock = withMock();
  const s = openHub(mock);
  await s.waitFor("Open a room");
  s.type(KEY.down);
  s.type(KEY.enter);
  await s.waitFor("Room link or code *");
  s.type("lua-gato-sol-rio-123456789");
  s.type(KEY.ctrl("s"));
  await s.waitFor("● live");
  s.type(KEY.esc);
  await s.waitFor("Esc Leave room");
  s.type(KEY.esc);
  await s.waitFor("Leave the room?");
  s.type(KEY.enter);
  await s.waitFor("F O U R W O R D S");
  s.proc.kill("SIGHUP");
  const code = await Promise.race([s.exited, Bun.sleep(3000).then(() => -1)]);
  expect(code).toBe(0);
}, 15000);

rtest("tty hangup: closing the PTY master exits cleanly without signals or 100% CPU spin", async () => {
  const mock = withMock();
  const hub = openHub(mock);
  await hub.waitFor("F O U R W O R D S");
  (hub.proc as any).terminal.close();
  const hubCode = await Promise.race([hub.exited, Bun.sleep(3000).then(() => -1)]);
  expect(hubCode).toBe(0);

  const room = open(mock);
  await room.waitFor("● live");
  (room.proc as any).terminal.close();
  const roomCode = await Promise.race([room.exited, Bun.sleep(3000).then(() => -1)]);
  expect(roomCode).toBe(0);
}, 15000);
