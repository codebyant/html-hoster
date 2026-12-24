# html-hoster

Publish static HTML pages via REST API or AI agent. Send HTML, get a public URL — no CMS, no dashboard, no deploy pipeline.

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/deploy/html-hoster)

```bash
curl -X PUT https://html.yoursite.com/api/pages/hello \
  -H "Authorization: Bearer $API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"html": "<h1>Hello world</h1>"}'
# → { "url": "https://html.yoursite.com/hello" }
```

---

## Quick start

```bash
git clone https://github.com/codebyant/html-hoster
cd html-hoster
API_KEY=change-me docker compose up -d
```

Pages are kept in the `pages` volume. The server starts at `http://localhost:3000`. Swagger UI available at `/api/docs` in `development` and `demo` modes.

### Two servers, same behavior

| | `apps/api-rs` (Rust) | `apps/api` (Bun) |
|---|---|---|
| Memory when idle | 3 MB | 55 MB |
| Peak memory under load | 26 MB | 198 MB |
| Image | 4 MB compressed, no runtime needed | needs Bun |

Both share the HTTP API, the MCP tools, the environment variables and the storage format, so you can switch in either direction without migrating data. Measured in Docker with 2 CPUs: 50 clients reading a 100 KB page, 20 clients publishing 1 MB pages and 20 clients submitting a page password.

---

## API

All write routes require `Authorization: Bearer <API_KEY>`.

| Method | Path | Auth | Description |
|--------|------|------|-------------|
| `GET` | `/api/pages` | yes | List all published pages |
| `PUT` | `/api/pages/:path` | yes | Publish or update a page (JSON body) |
| `POST` | `/api/pages/:path` | yes | Publish via file upload (multipart) |
| `GET` | `/api/pages/:path` | yes | Get page metadata |
| `DELETE` | `/api/pages/:path` | yes | Delete a page |
| `GET` | `/:path` | no | Serve published page publicly |

### Publish a page

```bash
curl -X PUT http://localhost:3000/api/pages/my-page \
  -H "Authorization: Bearer $API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"html": "<!DOCTYPE html><html><body><h1>Hello</h1></body></html>"}'
```

```json
{ "success": true, "url": "https://html.yoursite.com/my-page", "path": "my-page" }
```

### Password-protect a page

Add `password` to the publish body. Visitors see a password prompt; once they enter it, a signed cookie keeps the page unlocked for 12 hours.

```bash
curl -X PUT http://localhost:3000/api/pages/proposal \
  -H "Authorization: Bearer $API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"html": "<h1>For your eyes only</h1>", "password": "correct horse"}'
```

- Republishing without `password` keeps the current password.
- `"password": null` removes it.
- `password_hash` (bcrypt or argon2) can be sent instead of `password`, to move a protected page from another host without knowing its password.
- The multipart upload accepts a `password` field, and the MCP `publish_page` tool a `password` argument.
- Metadata responses show `password_protected`; the hash is never returned.

### Upload an HTML file

```bash
curl -X POST http://localhost:3000/api/pages/my-page \
  -H "Authorization: Bearer $API_KEY" \
  -F "file=@page.html"
```

### Get metadata

```bash
curl http://localhost:3000/api/pages/my-page \
  -H "Authorization: Bearer $API_KEY"
```

```json
{ "path": "my-page", "url": "https://html.yoursite.com/my-page", "updated_at": "2025-01-01T00:00:00.000Z" }
```

### Delete

```bash
curl -X DELETE http://localhost:3000/api/pages/my-page \
  -H "Authorization: Bearer $API_KEY"
```

### Path rules

Segments: `[a-zA-Z0-9_-]` only, max 5 levels deep, cannot start with `api`. New pages also cannot start with `assets` or `i18n`, or be named `health` or `mcp`.

Valid: `my-page`, `docs/getting-started`, `campaigns/2025/hero`  
Invalid: `../etc/passwd`, `api/anything`, `my page` (space), `page.html` (dot)

---

## MCP (AI agent integration)

html-hoster ships a native MCP server. Claude Desktop, Claude Code, Cursor, and any compatible agent can call `publish_page`, `get_page_meta`, `delete_page`, and `list_pages` as native tools.

### Configure Claude Desktop or Claude Code

The MCP server runs inside the HTTP server at `/mcp`. Connect via `mcp-remote`:

```json
{
  "mcpServers": {
    "html-hoster": {
      "command": "npx",
      "args": [
        "-y",
        "mcp-remote@latest",
        "https://html.yoursite.com/mcp",
        "--header",
        "Authorization:${HTML_HOSTER_AUTH}"
      ],
      "env": {
        "HTML_HOSTER_AUTH": "Bearer your-api-key"
      }
    }
  }
}
```

For local development, replace the URL with `http://localhost:3000/mcp`.

### Available tools

| Tool | Description |
|------|-------------|
| `publish_page` | Publish or replace a page (`path` + `html`) |
| `get_page_meta` | Get URL and last-updated timestamp |
| `delete_page` | Remove a published page |
| `list_pages` | List all published pages with URLs |

### Test the MCP endpoint

With the server running, connect directly:

```bash
curl -N -H "Authorization: Bearer $API_KEY" \
  -H "Accept: text/event-stream" \
  http://localhost:3000/mcp
```

---

## Environment variables

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `API_KEY` | yes | — | Bearer token for all write routes |
| `PUBLIC_BASE_URL` | yes | `http://localhost:3000` | Base URL returned in responses |
| `APP_ENV` | no | `production` | `development` · `demo` · `production` |
| `STORAGE_DRIVER` | no | `local` | `local` or `s3` |
| `LOCAL_STORAGE_DIR` | no | `./data` | Directory for local storage |
| `DISABLE_LANDING` | no | `false` | Return 404 for `/` instead of the landing page |
| `ROOT_REDIRECT` | no | — | Redirect `/` to this URL (takes priority over `DISABLE_LANDING`) |
| `PAGE_UNLOCK_SECRET` | no | `API_KEY` | Secret that signs the unlock cookie of password-protected pages |
| `MAX_HTML_SIZE_MB` | no | `5` | Max HTML payload in MB |
| `PORT` | no | `3000` | HTTP port |
| `S3_BUCKET` | s3 | — | Bucket name (required for s3) |
| `S3_ACCESS_KEY_ID` | s3 | — | Access key (required for s3) |
| `S3_SECRET_ACCESS_KEY` | s3 | — | Secret key (required for s3) |
| `S3_REGION` | no | `us-east-1` | Bucket region |
| `S3_ENDPOINT` | no | — | Custom endpoint (MinIO, R2, non-AWS) |

### App modes (`APP_ENV`)

| Mode | Swagger | Writes | Storage |
|------|---------|--------|---------|
| `development` | enabled | enabled | local/s3 |
| `demo` | enabled | blocked (403) | no-op |
| `production` | disabled | enabled | local/s3 |

---

## Deploy

### Railway (recommended)

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/deploy/html-hoster)

One-click deploy with the button above, or connect the GitHub repo manually. Set the service **Root Directory** to `apps/api-rs` for the Rust server, or `apps/api` for the Bun one. Each holds its own `railway.toml`. Set the required variables in the dashboard:

```
API_KEY=...
PUBLIC_BASE_URL=https://your-app.up.railway.app
APP_ENV=production
```

Then choose where pages are kept, because the Railway filesystem is ephemeral:

- **Volume:** attach one mounted at `/data` and set `LOCAL_STORAGE_DIR=/data`.
- **S3:** set `STORAGE_DRIVER=s3`, `S3_BUCKET`, `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`.

### Moving from the Bun server to the Rust one

1. Back up the volume or bucket.
2. Change the Root Directory from `apps/api` to `apps/api-rs`. Remove any custom build or start command from the service settings.
3. Keep the same variables and the same volume. Pages, passwords and unlocked visitors keep working.

To go back, restore the previous Root Directory.

What is different:

- An invalid `PORT` or `MAX_HTML_SIZE_MB` stops the server at startup with a clear message. `MAX_HTML_SIZE_MB` takes a plain number: `5`, not `5MB`.
- `.env` files are not read by the server itself. Docker Compose reads them.
- A page whose metadata file is damaged answers 500 instead of being shown without its password. Publish it again with `password` set (or `null`) to repair it.
- Storage failures answer 500 instead of 404, with the likely reason (full, access denied, bucket not found, unavailable). The log has the full detail.
- The storage is checked at startup. A problem is logged, and the server keeps running.
- Every request is logged with its method, path, status and duration.

### Docker

```bash
docker build -t html-hoster apps/api-rs
docker run -d -p 3000:3000 -v html-hoster:/data \
  -e API_KEY=secret -e PUBLIC_BASE_URL=https://html.yoursite.com \
  html-hoster
```

Behind a reverse proxy, make it set `X-Real-IP`. The limit on password attempts uses it to tell visitors apart.

### Manual (any host with Bun)

```bash
API_KEY=secret \
PUBLIC_BASE_URL=https://html.yoursite.com \
STORAGE_DRIVER=s3 \
S3_BUCKET=my-pages \
... \
bun run start
```

### Local S3

Any S3-compatible server works. For example, with [RustFS](https://github.com/rustfs/rustfs):

```bash
docker run -p 9000:9000 \
  -e RUSTFS_ACCESS_KEY=localadmin \
  -e RUSTFS_SECRET_KEY=localadmin \
  rustfs/rustfs
```

Create the bucket, then set:

```env
STORAGE_DRIVER=s3
S3_ENDPOINT=http://localhost:9000
S3_BUCKET=html-pages
S3_ACCESS_KEY_ID=localadmin
S3_SECRET_ACCESS_KEY=localadmin
```

---

## Contributing

Contributions are welcome. The project is intentionally small — keep that in mind before proposing new features.

### Setup

```bash
git clone https://github.com/codebyant/html-hoster

# Rust server
cd html-hoster/apps/api-rs
API_KEY=dev APP_ENV=development cargo run
cargo test

# Bun server
cd html-hoster/apps/api
bun install
cp .env.example .env
bun run dev
```

A change to the HTTP or MCP behavior must reach both servers. The parity suite sends the same requests to each and compares the answers:

```bash
cd apps/api-rs
cargo build && bun parity/run.ts
```

### Project structure

```
apps/api-rs/          # the hosting API in Rust
  src/
    main.rs           # startup and graceful shutdown
    app.rs            # shared state, router, health check
    config.rs         # env vars, typed config
    path.rs           # path validation (PagePath)
    pages.rs          # publishing rules shared by REST and MCP
    protection.rs     # password hashing, unlock cookie, attempt limit
    prompt.rs         # password form
    routes/           # api, docs, mcp, public
    storage/          # local, s3
  public/             # copy of apps/api/public
  parity/run.ts       # compares this server with apps/api
apps/api/             # the hosting API in Bun
  src/
    index.ts          # app entry point, route mounting
    config.ts         # env vars, typed config object
    middleware/
      auth.ts         # API key check (Bearer or raw token)
      demo.ts         # blocks writes in demo mode
    routes/
      api.ts          # REST API routes
      docs.ts         # OpenAPI spec + Swagger UI
      mcp_route.ts    # MCP server over SSE (mcp-remote)
      serve.ts        # landing page + public HTML serving
    storage/
      types.ts        # StorageDriver interface
      local.ts        # filesystem implementation
      s3.ts           # S3-compatible implementation
      demo.ts         # no-op implementation for demo mode
      index.ts        # factory (create_storage)
    utils/
      path.ts         # path validation (normalize_path, PathError)
  public/
    index.html        # landing page
    assets/           # static assets (logo, etc.)
    i18n/             # translation files (pt.json, en.json, ...)
apps/companion/       # desktop companion app (Tauri)
```

### Adding a translation

1. Copy `apps/api/public/i18n/en.json` → `apps/api/public/i18n/{lang}.json`, and add the same file to `apps/api-rs/public/i18n/`
2. Translate all values (keep keys and `_meta.lang` / `_meta.flag` correct)
3. Set `_meta.contributor` to your GitHub username
4. Open a PR — the language switcher picks it up automatically

### Guidelines

- Keep changes minimal and focused — one thing per PR
- No new dependencies without discussion
- TypeScript strict mode is on — no `any`. Rust must pass `cargo fmt --check` and `cargo clippy -- -D warnings`
- New routes go through `normalize_path` (or `PagePath` in Rust) for anything user-supplied
- Test the three modes (`development`, `demo`, `production`) if touching startup or middleware

---

## License

MIT — see [LICENSE](LICENSE).  
Made by [Antônio Miranda](https://antmiranda.dev).
