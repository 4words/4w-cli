/** End-to-end coverage for MCP 2026-07-28 extensions, PRO keys, word_lang, tagid, butler, limits, and stream uploads. */
import { afterEach, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const exe = process.platform === "win32" ? "4w.exe" : "4w";
const rustBin = [
  process.env.FOURWORDS_TEST_BIN,
  join(root, "target/release", exe),
  join(root, "target/debug", exe),
].find((p) => p && existsSync(p) && !p.endsWith(".ts"));

const etest = test.skipIf(!rustBin);

const cleanups: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const fn of cleanups.splice(0).reverse()) await fn();
});

type RecordedRpc = { method: string; name?: string; arguments?: Record<string, unknown>; mcpName?: string | null };
type RecordedStream = { query: Record<string, string>; headers: Record<string, string>; body: Uint8Array };

function startExtendedMock() {
  const rpcs: RecordedRpc[] = [];
  const streams: RecordedStream[] = [];
  let lastDocVersion = 1;
  let lastButler = true;

  const server = Bun.serve({
    port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      if (req.method === "PUT" && url.pathname === "/api/upload/file") {
        const body = new Uint8Array(await req.arrayBuffer());
        const query: Record<string, string> = {};
        for (const [k, v] of url.searchParams.entries()) query[k] = v;
        const headers: Record<string, string> = {};
        req.headers.forEach((v, k) => {
          headers[k.toLowerCase()] = v;
        });
        streams.push({ query, headers, body });
        return Response.json({
          ok: true,
          id: "stream-1",
          words: "arq-sol-mar-luz-123456789",
          url: "https://4words.example/arq-sol-mar-luz-123456789",
          fourwords_url: "https://4words.example/arq-sol-mar-luz-123456789",
          delete_url: "https://4words.example/d/delstream123",
          size: body.byteLength,
        });
      }
      if (req.method === "POST" && url.pathname === "/mcp") {
        const body = (await req.json()) as { id?: unknown; method?: string; params?: Record<string, any> };
        const method = body.method ?? "";
        const params = body.params ?? {};
        rpcs.push({
          method,
          name: params.name,
          arguments: params.arguments,
          mcpName: req.headers.get("mcp-name"),
        });
        const rpc = (result: unknown) => Response.json({ jsonrpc: "2.0", id: body.id ?? 1, result });

        if (method === "initialize") {
          return rpc({
            protocolVersion: "2026-07-28",
            capabilities: { tools: { listChanged: true }, prompts: { listChanged: true }, resources: { subscribe: false, listChanged: true } },
            serverInfo: { name: "FourWords", version: "1.6.0" },
          });
        }
        if (method === "notifications/initialized") {
          return new Response(null, { status: 202 });
        }
        if (method === "server/discover") {
          return rpc({
            protocolVersion: "2026-07-28",
            serverInfo: { name: "FourWords", version: "1.6.0" },
            capabilities: { tools: {}, prompts: {}, resources: {} },
            extensions: ["io.modelcontextprotocol/skills"],
          });
        }
        if (method === "tools/list") {
          if (!params.cursor) {
            return rpc({
              tools: [
                { name: "upload_text", description: "Upload text", inputSchema: { type: "object" } },
                { name: "chat_create", description: "Create chat room", inputSchema: { type: "object" } },
              ],
              nextCursor: "page-2",
            });
          }
          return rpc({
            tools: [
              { name: "chat_send", description: "Send message", inputSchema: { type: "object" } },
              { name: "chat_moderate", description: "Moderate room", inputSchema: { type: "object" } },
            ],
          });
        }
        if (method === "prompts/list") {
          return rpc({
            prompts: [
              { name: "fourwords_listen_room", description: "Listen to room", arguments: [{ name: "room", required: true }] },
              { name: "fourwords_create_room", description: "Create room brief", arguments: [{ name: "topic", required: false }] },
            ],
          });
        }
        if (method === "prompts/get") {
          const promptName = params.name ?? req.headers.get("mcp-name") ?? "unknown";
          const topic = params.arguments?.topic ?? "general";
          return rpc({
            description: `Prompt ${promptName}`,
            messages: [{ role: "user", content: { type: "text", text: `Prompt ${promptName} topic=${topic}` } }],
          });
        }
        if (method === "resources/list") {
          return rpc({
            resources: [
              { uri: "skill://fourwords-collaboration/SKILL.md", name: "FourWords Collaboration Skill", mimeType: "text/markdown" },
            ],
          });
        }
        if (method === "resources/templates/list") {
          return rpc({
            resourceTemplates: [
              { uriTemplate: "fourwords://room/{room}/doc", name: "Room markdown doc", mimeType: "text/markdown" },
            ],
          });
        }
        if (method === "resources/read") {
          const uri = params.uri ?? "";
          return rpc({
            contents: [{ uri, mimeType: "text/markdown", text: uri.startsWith("skill://") ? "# FourWords Skill\nUse chat_wait_events." : `# Resource ${uri}` }],
          });
        }
        if (method === "tools/call") {
          const name = params.name ?? "";
          const args = (params.arguments ?? {}) as Record<string, any>;
          const okJson = (data: Record<string, unknown>) =>
            rpc({ content: [{ type: "text", text: JSON.stringify(data) }], structuredContent: data });
          if (name === "upload_text" || name === "upload_file") {
            return okJson({
              ok: true,
              words: "sol-mar-lua-rio-123456789",
              url: "https://4words.example/sol-mar-lua-rio-123456789",
              fourwords_url: "https://4words.example/sol-mar-lua-rio-123456789",
              delete_url: "https://4words.example/d/deltxt123",
              burn: args.burn ?? true,
            });
          }
          if (name === "chat_create") {
            return okJson({
              ok: true,
              combo: "lua-gato-sol-rio-123456789",
              room: "lua-gato-sol-rio-123456789",
              room_id: "room-uuid-1",
              url: "https://4words.example/lua-gato-sol-rio-123456789",
              fourwords_url: "https://4words.example/lua-gato-sol-rio-123456789",
              room_url: "https://4words.example/lua-gato-sol-rio-123456789",
              admin_key: "fwadm_00112233445566778899aabbccddeeff",
              llm_key: "fwllm_ffeeddccbbaa99887766554433221100",
              llm_prompt: "Use fwllm_ffeeddccbbaa99887766554433221100",
              nick: args.nick ?? args.llm_name ?? "eu-1",
              tagid: args.tagid ?? null,
            });
          }
          if (name === "chat_join") {
            return okJson({
              ok: true,
              room: args.room,
              room_id: "room-uuid-1",
              room_url: `https://4words.example/${args.room}`,
              nick: args.nick ?? "agent-1",
              role: args.llm_key ? "llm" : "human",
              tagid: args.tagid ?? null,
              doc_version: lastDocVersion,
              participants: [],
            });
          }
          if (name === "chat_register_llm") {
            return okJson({
              ok: true,
              room: args.room,
              llm_key: "fwllm_11112222333344445555666677778888",
              llm_name: args.llm_name,
              tagid: args.tagid ?? null,
            });
          }
          if (name === "chat_send" || name === "chat_send_file") {
            return okJson({
              ok: true,
              seq: 42,
              nick: args.nick ?? "eu-1",
              tagid: args.tagid ?? null,
              text: args.text ?? "",
              file_url: args.file_url ?? "https://4words.example/arq-aaa-bbb-ccc-123456789",
            });
          }
          if (name === "chat_save_doc") {
            lastDocVersion += 1;
            return okJson({
              ok: true,
              version: lastDocVersion,
              updated_at: 1000 + lastDocVersion,
              download_url: args.download_url ?? null,
            });
          }
          if (name === "chat_wait_events") {
            return okJson({
              ok: true,
              timed_out: false,
              cursor: args.since_seq ?? 0,
              events: [],
            });
          }
          if (name === "chat_moderate") {
            if (args.action === "set_butler") {
              lastButler = Boolean(args.enabled);
              return okJson({ ok: true, action: "set_butler", butler_enabled: lastButler });
            }
            return okJson({ ok: true, action: args.action ?? "list_bans", bans: [] });
          }
          if (name === "chat_messages") return okJson({ ok: true, messages: [] });
          if (name === "chat_get_doc") return okJson({ ok: true, content: "# Doc", version: lastDocVersion, updated_at: 99 });
          if (name === "chat_participants") return okJson({ ok: true, participants: [] });
          if (name === "chat_roll_nick") return okJson({ ok: true, nick: args.nick ?? "new-nick" });
          return okJson({ ok: true });
        }
      }
      return new Response("not found", { status: 404 });
    },
  });
  cleanups.push(() => server.stop(true));
  return { mcpUrl: `http://127.0.0.1:${server.port}/mcp`, rpcs, streams };
}

async function makeEnv(mcpUrl: string, extra: Record<string, string> = {}) {
  const dir = await mkdtemp(join(tmpdir(), "4w-ext-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  return {
    dir,
    env: {
      ...process.env as Record<string, string>,
      FOURWORDS_MCP_URL: mcpUrl,
      FOURWORDS_HISTORY_FILE: join(dir, "history.json"),
      FOURWORDS_CONFIG_FILE: join(dir, "config.json"),
      FOURWORDS_NO_UPDATE_CHECK: "1",
      FOURWORDS_LANG: "en",
      ...extra,
    },
  };
}

async function runCli(args: string[], env: Record<string, string>, stdinText?: string) {
  const proc = Bun.spawn([rustBin!, ...args], {
    env,
    stdin: stdinText !== undefined ? new TextEncoder().encode(stdinText) : undefined,
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text()]);
  return { code: await proc.exited, stdout, stderr };
}

etest("doctor reports paginated tools, protocol metadata, prompts, and resources", async () => {
  const mock = startExtendedMock();
  const { env } = await makeEnv(mock.mcpUrl);
  const res = await runCli(["doctor"], env);
  expect(res.code).toBe(0);
  const out = JSON.parse(res.stdout);
  expect(out.ok).toBe(true);
  expect(out.protocol).toBe("2026-07-28");
  expect(out.server).toMatchObject({ name: "FourWords", version: "1.6.0" });
  expect(out.tools).toBe(4);
  expect(out.prompts).toBe(2);
  expect(out.resources).toBe(1);
  expect(out.resource_templates).toBe(1);
});

etest("mcp discover, prompts, prompt (with Mcp-Name), resources, read, and skill work", async () => {
  const mock = startExtendedMock();
  const { env } = await makeEnv(mock.mcpUrl);

  const disc = await runCli(["mcp", "discover"], env);
  expect(disc.code).toBe(0);
  expect(JSON.parse(disc.stdout).serverInfo.version).toBe("1.6.0");

  const prompts = await runCli(["mcp", "prompts"], env);
  expect(prompts.code).toBe(0);
  expect(JSON.parse(prompts.stdout)).toHaveLength(2);

  const promptRaw = await runCli(["mcp", "prompt", "fourwords_create_room", '{"topic":"rust"}', "--raw"], {
    ...env,
    FOURWORDS_STATELESS: "1",
  });
  expect(promptRaw.code).toBe(0);
  expect(promptRaw.stdout).toContain("Prompt fourwords_create_room topic=rust");
  const getPromptRpc = mock.rpcs.find((r) => r.method === "prompts/get");
  expect(getPromptRpc?.mcpName).toBe("fourwords_create_room");

  const resources = await runCli(["mcp", "resources"], env);
  expect(resources.code).toBe(0);
  const resJson = JSON.parse(resources.stdout);
  expect(resJson.resources).toHaveLength(1);
  expect(resJson.resourceTemplates).toHaveLength(1);

  const skill = await runCli(["mcp", "skill", "--raw"], env);
  expect(skill.code).toBe(0);
  expect(skill.stdout).toContain("# FourWords Skill");

  const readRoom = await runCli(["mcp", "read", "fourwords://room/lua-gato-sol-rio-123456789/doc", "--raw"], env);
  expect(readRoom.code).toBe(0);
  expect(readRoom.stdout).toContain("# Resource fourwords://room/lua-gato-sol-rio-123456789/doc");
});

etest("PRO key forwards prokeynotify to MCP calls and PUT /api/upload/file, and rejects insecure key files", async () => {
  const mock = startExtendedMock();
  const { dir, env } = await makeEnv(mock.mcpUrl);
  const proKey = "fwpn_0123456789abcdef0123456789abcdef";
  const keyFile = join(dir, "pro.key");
  await writeFile(keyFile, proKey);
  if (process.platform !== "win32") {
    await chmod(keyFile, 0o644);
    const badPerm = await runCli(["--pro-key-file", keyFile, "text", "hello"], env);
    expect(badPerm.code).toBe(1);
  }

  const badFormat = await runCli(["--pro-key", "fwpn_short", "text", "hello"], env);
  expect(badFormat.code).toBe(1);

  if (process.platform !== "win32") {
    await chmod(keyFile, 0o600);
  }
  const textOk = await runCli(["--pro-key-file", keyFile, "text", "hello", "--word-lang", "pt"], env);
  expect(textOk.code).toBe(0);
  const uploadRpc = mock.rpcs.find((r) => r.method === "tools/call" && r.name === "upload_text")!;
  expect(uploadRpc.arguments).toMatchObject({ content: "hello", prokeynotify: proKey, lang: "pt" });

  const uploadPath = join(dir, "blob.bin");
  await writeFile(uploadPath, "stream-payload");
  const streamRes = await runCli(["--prokeynotify", proKey, "file", uploadPath, "--stream", "--word-lang", "es"], env);
  expect(streamRes.code).toBe(0);
  expect(mock.streams).toHaveLength(1);
  expect(mock.streams[0].query.prokeynotify).toBe(proKey);
  expect(mock.streams[0].query.lang).toBe("es");
  expect(mock.streams[0].headers["x-pro-notify-key"]).toBe(proKey);
  expect(new TextDecoder().decode(mock.streams[0].body)).toBe("stream-payload");
});

etest("tagid, word_lang, room send stdin/4000-char limit, send-file --stream, wait 55s/cycles, save 200k, and set_butler work", async () => {
  const mock = startExtendedMock();
  const { dir, env } = await makeEnv(mock.mcpUrl);
  const room = "lua-gato-sol-rio-123456789";

  // room create saves vault keys including llm_prompt & forwards word-lang + tagid
  const created = await runCli(
    ["room", "create", "--json", "--llm-name", "codex", "--tagid", "eng1", "--word-lang", "en"],
    env,
  );
  expect(created.code).toBe(0);
  const createRpc = mock.rpcs.find((r) => r.name === "chat_create")!;
  expect(createRpc.arguments).toMatchObject({ llm_name: "codex", tagid: "eng1", lang: "en" });

  // invalid tagid rejected
  const badTag = await runCli(["room", "join", room, "--tagid", "bad_tag!"], env);
  expect(badTag.code).toBe(1);

  // room send from stdin at 4000 chars succeeds; 4001 chars fails
  const msg4000 = "a".repeat(4000);
  const sendOk = await runCli(["room", "send", room, "-", "--tagid", "cli2"], env, msg4000);
  expect(sendOk.code).toBe(0);
  const sendRpc = mock.rpcs.find((r) => r.name === "chat_send")!;
  expect(sendRpc.arguments).toMatchObject({ url: room, text: msg4000, tagid: "cli2" });

  const sendTooLong = await runCli(["room", "send", room, "-"], env, "a".repeat(4001));
  expect(sendTooLong.code).toBe(1);

  // room send --file-url
  const sendUrl = await runCli(
    ["room", "send", room, "see attachment", "--file-url", "https://4words.example/arq-a-b-c-1", "--filename", "out.txt", "--file-format", "text/plain"],
    env,
  );
  expect(sendUrl.code).toBe(0);
  expect(mock.rpcs.filter((r) => r.name === "chat_send").at(-1)?.arguments).toMatchObject({
    url: room,
    file_url: "https://4words.example/arq-a-b-c-1",
    filename: "out.txt",
    file_format: "text/plain",
  });

  // room send-file --stream
  const streamFile = join(dir, "clip.dat");
  await writeFile(streamFile, "room-stream-bytes");
  const sendFileStream = await runCli(["room", "send-file", room, streamFile, "--stream", "--word-lang", "pt"], env);
  expect(sendFileStream.code).toBe(0);
  expect(mock.streams.at(-1)?.query.lang).toBe("pt");

  // room send-file --encrypt + FOURWORDS_PRO_KEY / FOURWORDS_TAGID / FOURWORDS_WORD_LANG env vars
  const plainFile = join(dir, "secret.txt");
  await writeFile(plainFile, "top-secret-attachment");
  const envVarsRun = await runCli(
    ["room", "send-file", room, plainFile, "--encrypt"],
    {
      ...env,
      FOURWORDS_PRO_KEY: "fwpn_fedcba9876543210fedcba9876543210",
      FOURWORDS_TAGID: "env1",
      FOURWORDS_WORD_LANG: "es",
    },
  );
  expect(envVarsRun.code).toBe(0);
  const uploadEncCall = mock.rpcs.filter((r) => r.method === "tools/call" && r.name === "upload_file").at(-1)!;
  expect(uploadEncCall.arguments).toMatchObject({
    lang: "es",
    prokeynotify: "fwpn_fedcba9876543210fedcba9876543210",
  });
  const encSendCall = mock.rpcs.filter((r) => r.method === "tools/call" && r.name === "chat_send").at(-1)!;
  expect(encSendCall.arguments).toMatchObject({
    url: room,
    tagid: "env1",
    prokeynotify: "fwpn_fedcba9876543210fedcba9876543210",
  });
  expect(String(encSendCall.arguments?.file_url)).toContain("#key=");

  // room save supports 200,000 chars and --download-url, rejects 200,001 chars
  const doc200k = join(dir, "big.md");
  await writeFile(doc200k, "m".repeat(200_000));
  const saveOk = await runCli(["room", "save", room, doc200k, "--base", "1", "--download-url", "https://4words.example/dl"], env);
  expect(saveOk.code).toBe(0);
  expect(mock.rpcs.find((r) => r.name === "chat_save_doc")?.arguments).toMatchObject({
    url: room,
    base_updated_at: 1,
    download_url: "https://4words.example/dl",
  });

  const doc200k1 = join(dir, "too-big.md");
  await writeFile(doc200k1, "m".repeat(200_001));
  const saveFail = await runCli(["room", "save", room, doc200k1, "--base", "1"], env);
  expect(saveFail.code).toBe(1);

  // room wait accepts up to 55s / 55000ms / 5 cycles + --include-self, rejects >55s or >5 cycles
  const waitSec = await runCli(
    ["room", "wait", room, "--timeout", "55", "--cycles", "5", "--include-self", "--tagid", "w1"],
    env,
  );
  expect(waitSec.code).toBe(0);
  expect(mock.rpcs.find((r) => r.name === "chat_wait_events")?.arguments).toMatchObject({
    url: room,
    timeout_seconds: 55,
    max_wait_cycles: 5,
    ignore_self: false,
    tagid: "w1",
  });
  const waitMs = await runCli(["room", "wait", room, "--timeout-ms", "55000"], env);
  expect(waitMs.code).toBe(0);
  expect(mock.rpcs.filter((r) => r.name === "chat_wait_events").at(-1)?.arguments).toMatchObject({
    url: room,
    timeout_ms: 55000,
  });
  expect((await runCli(["room", "wait", room, "--timeout", "56"], env)).code).toBe(1);
  expect((await runCli(["room", "wait", room, "--timeout-ms", "56000"], env)).code).toBe(1);
  expect((await runCli(["room", "wait", room, "--cycles", "6"], env)).code).toBe(1);

  // room moderate set_butler uses --from-history for admin_key saved by room create
  const modDisable = await runCli(["room", "moderate", room, "set_butler", "--disable", "--from-history"], env);
  expect(modDisable.code).toBe(0);
  expect(JSON.parse(modDisable.stdout).butler_enabled).toBe(false);
  expect(mock.rpcs.find((r) => r.name === "chat_moderate")?.arguments).toMatchObject({
    url: room,
    action: "set_butler",
    enabled: false,
    admin_key: "fwadm_00112233445566778899aabbccddeeff",
  });
});
