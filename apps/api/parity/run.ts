/**
 * Sends the same requests to the original Bun server and to this one, and compares
 * status, headers and body. Then checks that each can use the data the other wrote.
 *
 * The Bun server is no longer in the tree. Take it from its last commit:
 *
 *   git worktree add ../../../html-hoster-bun 9958ed5
 *   (cd ../../../html-hoster-bun/apps/api && bun install)
 *   cargo build && BUN_API_DIR=../../../html-hoster-bun/apps/api bun parity/run.ts
 *
 * Set S3_ENDPOINT, S3_ACCESS_KEY_ID and S3_SECRET_ACCESS_KEY to test the S3 driver. It
 * needs the empty buckets parity-bun, parity-rust and parity-shared.
 */
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const ROOT = path.resolve(import.meta.dir, "..");
if (!process.env.BUN_API_DIR) throw new Error("Set BUN_API_DIR to the Bun server's folder");
const BUN_DIR = path.resolve(process.env.BUN_API_DIR);
const EXE = process.platform === "win32" ? ".exe" : "";
const RUST_BIN = path.resolve(process.env.RUST_BIN ?? path.join(ROOT, `target/debug/html-hoster${EXE}`));
const TEMP = mkdtempSync(path.join(tmpdir(), "parity-"));
const S3 = Boolean(process.env.S3_ENDPOINT);
const BASE_URL = "https://pages.example";
const KEY = { Authorization: "Bearer test-key" };
const JSON_KEY = { ...KEY, "Content-Type": "application/json" };

type Kind = "bun" | "rust";
interface Server { kind: Kind; url: string; stop(): Promise<void> }

let next_port = 3950;

async function start(kind: Kind, store: string, extra: Record<string, string> = {}): Promise<Server> {
  const port = next_port++;
  const proc = Bun.spawn(kind === "bun" ? ["bun", "src/index.ts"] : [RUST_BIN], {
    cwd: kind === "bun" ? BUN_DIR : ROOT,
    env: {
      ...process.env,
      API_KEY: "test-key",
      PAGE_UNLOCK_SECRET: "unlock",
      PUBLIC_BASE_URL: `${BASE_URL}/`,
      PORT: String(port),
      MAX_HTML_SIZE_MB: "0.5",
      STORAGE_DRIVER: S3 ? "s3" : "local",
      S3_BUCKET: `parity-${store}`,
      LOCAL_STORAGE_DIR: path.join(TEMP, store),
      ...extra,
    },
    stdout: "ignore",
    stderr: "ignore",
  });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; ; i++) {
    if (await fetch(`${url}/health`).then((r) => r.ok, () => false)) break;
    if (i > 100 || proc.exitCode !== null) throw new Error(`${kind} did not start`);
    await Bun.sleep(100);
  }
  return { kind, url, stop: async () => { proc.kill(); await proc.exited; } };
}

// ── Comparison ──────────────────────────────────────────────────────────────

let passed = 0;
const failures: string[] = [];

function check(name: string, bun: unknown, rust: unknown) {
  const [a, b] = [JSON.stringify(bun, null, 1), JSON.stringify(rust, null, 1)];
  if (a === b) { passed++; return; }
  failures.push(name);
  console.log(`DIFF ${name}\n  bun:  ${a.slice(0, 1200)}\n  rust: ${b.slice(0, 1200)}`);
}

const normalize = (text: string) =>
  text
    .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<date>")
    .replace(/"uptime":[\d.]+/, '"uptime":0')
    .replace(/(hh_unlock_[0-9a-f]{16})=[\w-]{43}/, "$1=<token>")
    .replace(/sessionId=[\w-]{36}/, "sessionId=<id>");

async function snapshot(server: Server, url: string, init: RequestInit = {}) {
  const res = await fetch(server.url + url, { redirect: "manual", ...init });
  const headers = Object.fromEntries(
    [...res.headers].filter(([name]) => !["date", "content-length", "connection"].includes(name)),
  );
  // "UTF-8" and "utf-8" mean the same.
  if (headers["content-type"]) headers["content-type"] = headers["content-type"].toLowerCase();
  const attributes = headers["set-cookie"]?.split("; ").sort().join("; ");
  if (attributes) headers["set-cookie"] = normalize(attributes);
  return { status: res.status, headers, body: normalize(await res.text()) };
}

type Case = [name: string, url: string, init?: () => RequestInit];

const put = (body: unknown, headers: Record<string, string> = JSON_KEY) => () =>
  ({ method: "PUT", headers, body: typeof body === "string" ? body : JSON.stringify(body) });

const post = (fields: Record<string, string | File>, headers: Record<string, string> = KEY) => () => {
  const form = new FormData();
  for (const [name, value] of Object.entries(fields)) form.append(name, value);
  return { method: "POST", headers, body: form };
};

const login = (password: string, headers: Record<string, string> = {}) => () =>
  ({ method: "POST", headers, body: new URLSearchParams({ password }) });

const html = (content: string | Uint8Array) => new File([content], "page.html", { type: "text/html" });
const method = (name: string, headers: Record<string, string> = KEY) => () => ({ method: name, headers });
const BCRYPT = await Bun.password.hash("imported", { algorithm: "bcrypt", cost: 4 });
const ARGON2 = await Bun.password.hash("imported", { algorithm: "argon2id" });

const CASES: Case[] = [
  ["health", "/health"],
  ["health HEAD", "/health", method("HEAD")],
  ["health POST", "/health", method("POST")],
  ["health PUT", "/health", method("PUT")],
  ["health slash", "/health/"],
  ["config", "/api/config", method("GET")],
  ["config no auth", "/api/config"],
  ["config PUT", "/api/config", method("PUT")],
  ["wrong key", "/api/pages", method("GET", { Authorization: "Bearer nope" })],
  ["raw key", "/api/pages", method("GET", { Authorization: "test-key" })],
  ["lowercase bearer", "/api/pages", method("GET", { Authorization: "bearer test-key" })],
  ["list empty", "/api/pages", method("GET")],
  ["list slash", "/api/pages/", method("GET")],
  ["pages PUT no path", "/api/pages", put({ html: "x" })],
  ["pages PATCH no auth", "/api/pages/x", method("PATCH", {})],
  ["pages PATCH", "/api/pages/x", method("PATCH")],
  ["unknown api", "/api/nope"],
  ["api root", "/api"],
  ["docs hidden in production", "/api/docs"],

  ["put", "/api/pages/a/b", put({ html: "<head></head>olá" })],
  ["put again", "/api/pages/a/b", put({ html: "<html><head><title>t</title></head>é</html>" })],
  ["put extra slashes", "/api/pages//c//d/", put({ html: "no head" })],
  ["put encoded letters", "/api/pages/%65nc", put({ html: "x" })],
  ["put no auth", "/api/pages/x", put({ html: "x" }, {})],
  ["put bad json", "/api/pages/x", put("{x")],
  ["put empty body", "/api/pages/x", put("")],
  ["put number body", "/api/pages/x", put("5")],
  ["put array body", "/api/pages/x", put("[]")],
  ["put no html", "/api/pages/x", put({})],
  ["put blank html", "/api/pages/x", put({ html: " \n\ufeff" })],
  ["put html number", "/api/pages/x", put({ html: 5 })],
  ["put too large", "/api/pages/x", put({ html: "x".repeat(600_000) })],
  ["put huge", "/api/pages/x", put({ html: "x".repeat(6_000_000) })],
  ["put exact limit", "/api/pages/limit", put({ html: "x".repeat(524_288) })],
  ["put no content type", "/api/pages/noct", put({ html: "x" }, KEY)],
  ...["a%20b", "a.html", "a/b/c/d/e/f", "API/x", "health", "mcp", "assets/x", "i18n", "p%C3%A1gina", "a%2Fb", "a%5Cb"]
    .map((p): Case => [`put path ${p}`, `/api/pages/${p}`, put({ html: "x" })]),
  ["put allowed near-reserved", "/api/pages/health/x", put({ html: "x" })],

  ["password", "/api/pages/sec", put({ html: "secret", password: "abcd" })],
  ["password short", "/api/pages/x", put({ html: "x", password: "abc" })],
  ["password long", "/api/pages/x", put({ html: "x", password: "a".repeat(201) })],
  ["password emoji length", "/api/pages/emoji", put({ html: "x", password: "😀😀" })],
  ["password number", "/api/pages/x", put({ html: "x", password: 1234 })],
  ["password and hash", "/api/pages/x", put({ html: "x", password: "abcd", password_hash: BCRYPT })],
  ["password null and hash", "/api/pages/x", put({ html: "x", password: null, password_hash: BCRYPT })],
  ["bad hash", "/api/pages/x", put({ html: "x", password_hash: "$5$x" })],
  ["hash number", "/api/pages/x", put({ html: "x", password_hash: 5 })],
  ["hash null", "/api/pages/hash-null", put({ html: "x", password_hash: null })],
  ["bcrypt hash", "/api/pages/bcrypt", put({ html: "x", password_hash: BCRYPT })],
  ["argon2 hash", "/api/pages/argon", put({ html: "x", password_hash: ARGON2 })],
  ["republish keeps password", "/api/pages/sec", put({ html: "secret 2" })],
  ["meta protected", "/api/pages/sec", method("GET")],
  ["set then remove 1", "/api/pages/tmp", put({ html: "x", password: "abcd" })],
  ["set then remove 2", "/api/pages/tmp", put({ html: "x", password: null })],
  ["set then remove 3", "/tmp"],

  ["upload", "/api/pages/up", post({ file: html("<h1>up</h1>") })],
  ["upload with password", "/api/pages/up2", post({ file: html("up2"), password: "abcd" })],
  ["upload keeps password", "/api/pages/up2", post({ file: html("up2 v2") })],
  ["upload blank password removes", "/api/pages/up2", post({ file: html("up2 v3"), password: "" })],
  ["upload bad password", "/api/pages/up", post({ file: html("x"), password: "a" })],
  ["upload bom", "/api/pages/bom", post({ file: html("\ufeff<p>bom</p>") })],
  ["upload bom served", "/bom"],
  ["upload invalid utf-8", "/api/pages/latin", post({ file: html(new Uint8Array([60, 112, 62, 0xe9])) })],
  ["upload invalid utf-8 served", "/latin"],
  ["upload text field", "/api/pages/up", post({ file: "text" })],
  ["upload no file", "/api/pages/up", post({ other: "x" })],
  ["upload empty", "/api/pages/up", post({ file: html("") })],
  ["upload too large", "/api/pages/up", post({ file: html("x".repeat(600_000)) })],
  ["upload json", "/api/pages/up", () => ({ method: "POST", headers: JSON_KEY, body: "{}" })],
  ["upload urlencoded", "/api/pages/up", login("x", KEY)],
  ["upload no auth", "/api/pages/up", post({ file: html("x") }, {})],

  ["meta", "/api/pages/a/b", method("GET")],
  ["meta missing", "/api/pages/zzz", method("GET")],
  ["meta bad path", "/api/pages/a.b", method("GET")],
  ["meta reserved path", "/api/pages/health", method("GET")],

  ["serve", "/a/b"],
  ["serve HEAD", "/a/b", method("HEAD")],
  ["serve slashes", "//a//b/"],
  ["serve encoded", "/%61/b"],
  ["serve query", "/a/b?x=1"],
  ["serve no head", "/c/d"],
  ["serve missing", "/zzz"],
  ["serve bad path", "/a.html"],
  ["serve POST", "/a/b", method("POST")],
  ["serve DELETE", "/a/b", method("DELETE")],
  ["serve OPTIONS", "/a/b", method("OPTIONS")],

  ["prompt", "/sec"],
  ["prompt HEAD", "/sec", method("HEAD")],
  ["prompt pt", "/sec", method("GET", { "Accept-Language": "pt-BR,pt;q=0.9" })],
  ["prompt bad cookie", "/sec", method("GET", { Cookie: "hh_unlock_add93534eeb46380=x" })],
  ["login wrong", "/sec", login("nope", { "X-Real-IP": "1.1.1.1" })],
  ["login wrong pt", "/sec", login("nope", { "X-Real-IP": "1.1.1.1", "Accept-Language": "PT" })],
  ["login empty", "/sec", login("", { "X-Real-IP": "1.1.1.1" })],
  ["login no body", "/sec", method("POST", { "X-Real-IP": "1.1.1.1" })],
  ["login json", "/sec", () => ({ method: "POST", headers: { "X-Real-IP": "1.1.1.1", "Content-Type": "application/json" }, body: '{"password":"abcd"}' })],
  ["login right", "/sec", login("abcd", { "X-Real-IP": "1.1.1.1" })],
  ["login multipart", "/sec", post({ password: "abcd" }, { "X-Real-IP": "1.1.1.1" })],
  ["login bcrypt", "/bcrypt", login("imported")],
  ["login argon2", "/argon", login("imported")],
  ["login argon2 wrong", "/argon", login("nope")],
  ...Array.from({ length: 9 }, (_, i): Case => [`throttle ${i + 1}`, "/sec", login("nope", { "X-Forwarded-For": "2.2.2.2, 9.9.9.9" })]),
  ["throttle right password", "/sec", login("abcd", { "X-Forwarded-For": "2.2.2.2" })],
  ["throttle other visitor", "/sec", login("abcd", { "X-Forwarded-For": "3.3.3.3" })],

  ["landing", "/"],
  ["landing HEAD", "/", method("HEAD")],
  ["landing POST", "/", method("POST")],
  ["asset", "/assets/logo.svg"],
  ["asset missing", "/assets/nope.svg"],
  ["asset root", "/assets"],
  ["asset slash", "/assets/"],
  ["asset traversal", "/assets/%2e%2e%2findex.html"],
  ["asset POST", "/assets/logo.svg", method("POST")],
  ["i18n", "/i18n/pt.json"],
  ["i18n missing", "/i18n/xx.json"],
  ["i18n bad name", "/i18n/PT.json"],
  ["i18n nested", "/i18n/a/b"],

  ["mcp no auth", "/mcp"],
  ["mcp POST", "/mcp", method("POST")],
  ["mcp slash", "/mcp/", method("GET")],
  ["mcp message no auth", "/mcp/message", method("POST", {})],
  ["mcp message no session", "/mcp/message", () => ({ method: "POST", headers: KEY, body: "{}" })],
  ["mcp message bad session", "/mcp/message?sessionId=x", () => ({ method: "POST", headers: KEY, body: "{}" })],
  ["mcp message GET", "/mcp/message", method("GET")],

  ["delete", "/api/pages/a/b", method("DELETE")],
  ["delete again", "/api/pages/a/b", method("DELETE")],
  ["delete bad path", "/api/pages/a.b", method("DELETE")],
  ["delete no auth", "/api/pages/c/d", method("DELETE", {})],
  ["delete protected", "/api/pages/up2", method("DELETE")],
];

async function sorted_list(server: Server) {
  const res = await fetch(`${server.url}/api/pages`, { headers: KEY });
  const { pages } = JSON.parse(normalize(await res.text()));
  // The Bun server returns the order of the file system.
  return pages.sort((a: { path: string }, b: { path: string }) => (a.path < b.path ? -1 : 1));
}

/** Opens an MCP session, sends every message in order and returns the raw event stream. */
async function mcp(server: Server, messages: unknown[]): Promise<string> {
  const abort = new AbortController();
  const res = await fetch(`${server.url}/mcp`, { headers: KEY, signal: abort.signal });
  const reader = res.body!.pipeThrough(new TextDecoderStream()).getReader();
  let stream = "";
  const wait_events = async (count: number) => {
    while (stream.split("\n\n").length - 1 < count) stream += (await reader.read()).value ?? "";
  };
  await wait_events(1);
  const endpoint = stream.match(/data: (.*)/)![1]!;
  let events = 1;
  for (const message of messages) {
    const sent = await fetch(server.url + endpoint, { method: "POST", headers: KEY, body: JSON.stringify(message) });
    stream += `POST ${sent.status} ${await sent.text()}\n`;
    if ((message as { id?: unknown }).id !== undefined && (message as { method?: unknown }).method) await wait_events(++events);
  }
  abort.abort();
  await reader.cancel().catch(() => undefined);
  return normalize(stream);
}

let id = 0;
const rpc = (name: string, params?: unknown) => ({ jsonrpc: "2.0", id: ++id, method: name, params });
const tool = (name: string, args?: unknown) => rpc("tools/call", { name, arguments: args });
const MCP_MESSAGES = [
  rpc("initialize", { protocolVersion: "2024-11-05", capabilities: {}, clientInfo: { name: "t", version: "1" } }),
  { jsonrpc: "2.0", method: "notifications/initialized" },
  rpc("initialize", { protocolVersion: "1999-01-01", capabilities: {}, clientInfo: { name: "t", version: "1" } }),
  rpc("ping"), rpc("nope"), { foo: 1 }, [],
  { jsonrpc: "2.0", id: "text-id", method: "tools/list" },
  tool("get_server_config"), tool("list_pages", {}), tool("zzz"),
  tool("publish_page", { path: "mcp/page", html: "<p>olá</p>" }),
  tool("publish_page", { path: "mcp-sec", html: "x", password: "abcd" }),
  tool("publish_page", { path: "mcp-sec", html: "x2" }),
  tool("publish_page", { path: "mcp-sec", html: "x2", password: null }),
  tool("publish_page", { path: "mcp-sec", html: "x2", password: "a" }),
  tool("publish_page", { path: "mcp-sec", html: "x2", password: 5 }),
  tool("publish_page", { path: "health", html: "x" }),
  tool("publish_page", { path: "", html: "x" }), tool("publish_page", { path: "//", html: "x" }),
  tool("publish_page", { path: "x" }), tool("publish_page"),
  tool("publish_page", { path: "x", html: "x".repeat(600_000) }),
  tool("get_page_meta", { path: "mcp/page" }), tool("get_page_meta", { path: "zzz" }), tool("get_page_meta", {}),
  tool("delete_page", { path: "mcp/page" }), tool("delete_page", { path: "mcp/page" }), tool("delete_page", { path: "a b" }),
];

const DEMO_MESSAGES = [tool("publish_page", { path: "x", html: "x" }), tool("list_pages")];

async function on_both(run: (server: Server, step: (name: string, value: unknown) => void) => Promise<void>, extra = {}) {
  const results = await Promise.all((["bun", "rust"] as const).map(async (kind) => {
    const server = await start(kind, kind, extra);
    const steps: [string, unknown][] = [];
    try { await run(server, (name, value) => steps.push([name, value])); } finally { await server.stop(); }
    return steps;
  }));
  results[0]!.forEach(([name, value], i) => check(name, value, results[1]![i]?.[1]));
}

async function read_with_password(server: Server, page: string, password: string) {
  const res = await fetch(`${server.url}/${page}`, { ...login(password)(), redirect: "manual" });
  const cookie = res.headers.get("set-cookie")?.split(";")[0] ?? "";
  return { cookie, body: await (await fetch(`${server.url}/${page}`, { headers: { Cookie: cookie } })).text() };
}

try {
  await on_both(async (server, step) => {
    for (const [name, url, init] of CASES) step(name, await snapshot(server, url, init?.()));
    step("list", await sorted_list(server));
    const { body } = await read_with_password(server, "sec", "abcd");
    step("unlocked page", body);
    for (const page of await sorted_list(server)) {
      await fetch(`${server.url}/api/pages/${page.path}`, { method: "DELETE", headers: KEY });
    }
    const events = await mcp(server, MCP_MESSAGES);
    events.split("\n").forEach((line, i) => step(`mcp line ${i + 1}`, line));
  });

  await on_both(async (server, step) => {
    for (const [name, url, init] of [
      ["demo health", "/health"], ["demo put", "/api/pages/x", put({ html: "x" }, {})],
      ["demo delete", "/api/pages/x", method("DELETE")], ["demo patch", "/api/pages/x", method("PATCH")],
      ["demo get no auth", "/api/pages/x"], ["demo get", "/api/pages/x", method("GET")],
      ["demo list", "/api/pages", method("GET")], ["demo page", "/x"], ["demo docs", "/api/docs"],
      ["demo docs slash", "/api/docs/"], ["demo openapi", "/api/docs/openapi.json"], ["demo landing", "/"],
    ] as Case[]) step(name, await snapshot(server, url, init?.()));
    step("demo mcp", await mcp(server, DEMO_MESSAGES));
  }, { APP_ENV: "demo" });

  await on_both(async (server, step) => {
    step("redirect", await snapshot(server, "/"));
    step("development cookie", await snapshot(server, "/api/pages/dev", put({ html: "x", password: "abcd" })()));
    step("development login", await snapshot(server, "/dev", login("abcd")()));
    await fetch(`${server.url}/api/pages/dev`, { method: "DELETE", headers: KEY });
  }, { APP_ENV: "development", ROOT_REDIRECT: "https://site.example/", DISABLE_LANDING: "true" });

  await on_both(async (server, step) => {
    step("landing disabled", await snapshot(server, "/"));
  }, { DISABLE_LANDING: "true" });

  // Each server reads, unlocks and lists what the other one wrote.
  const [bun, rust] = await Promise.all([start("bun", "shared"), start("rust", "shared")]);
  const LONG = "ç".repeat(60);
  for (const [writer, reader] of [[bun, rust], [rust, bun]] as const) {
    const page = `from-${writer.kind}`;
    for (const [name, password] of [["short", "abcd"], ["long", LONG]] as const) {
      await fetch(`${writer.url}/api/pages/${page}/${name}`, put({ html: `olá ${name}`, password })());
      const [own, other] = [await read_with_password(writer, `${page}/${name}`, password), await read_with_password(reader, `${page}/${name}`, password)];
      check(`${page} ${name}: password and cookie`, own, other);
      check(`${page} ${name}: content`, true, other.body.includes(`olá ${name}`));
    }
  }
  check("shared list", await sorted_list(bun), await sorted_list(rust));
  for (const page of await sorted_list(bun)) await fetch(`${rust.url}/api/pages/${page.path}`, { method: "DELETE", headers: KEY });
  check("shared list after deletes", await sorted_list(bun), []);
  await Promise.all([bun.stop(), rust.stop()]);
} finally {
  rmSync(TEMP, { recursive: true, force: true });
}

console.log(`${passed} equal, ${failures.length} different (${S3 ? "s3" : "local"} storage)`);
process.exit(failures.length ? 1 : 0);
