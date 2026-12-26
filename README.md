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

The server is a single Rust binary: about 3 MB of memory when idle and a 4 MB compressed image. It replaced the original Bun server in December 2026. If you run that one, see [Updating from the Bun server](#updating-from-the-bun-server).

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

One-click deploy with the button above, or connect the GitHub repo manually. Set the service **Root Directory** to `apps/api`, which holds the `railway.toml`. Set the required variables in the dashboard:

```
API_KEY=...
PUBLIC_BASE_URL=https://your-app.up.railway.app
APP_ENV=production
```

Then choose where pages are kept, because the Railway filesystem is ephemeral:

- **Volume:** attach one mounted at `/app/data`. For another mount path, set `LOCAL_STORAGE_DIR` to it.
- **S3:** set `STORAGE_DRIVER=s3`, `S3_BUCKET`, `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`.

### Updating from the Bun server

Apply the update as usual. The Root Directory (`apps/api`), the variables and the volume or bucket stay the same. Pages, passwords, the API key and unlocked visitors keep working. A backup first is still a good idea.

To go back, roll back to the previous deployment in Railway, or deploy commit `9958ed5`, the last one with the Bun server. It reads the pages written by this one.

What is different:

- An invalid `PORT` or `MAX_HTML_SIZE_MB` stops the server at startup with a clear message.
- Pages are listed in alphabetical order.
- `.env` files are not read by the server itself. Docker Compose reads them.
- A page whose metadata file is damaged answers 500 instead of being shown without its password. Publish it again with `password` set (or `null`) to repair it.
- Storage failures answer 500 instead of 404, with the likely reason (full, access denied, bucket not found, unavailable). The log has the full detail.
- The storage is checked at startup. A problem is logged, and the server keeps running.
- Every request is logged with its method, path, status and duration.

### Docker

```bash
docker build -t html-hoster apps/api
docker run -d -p 3000:3000 -v html-hoster:/app/data \
  -e API_KEY=secret -e PUBLIC_BASE_URL=https://html.yoursite.com \
  html-hoster
```

Behind a reverse proxy, make it set `X-Real-IP`. The limit on password attempts uses it to tell visitors apart.

### Manual (any host with Rust)

```bash
cd apps/api
cargo build --release

API_KEY=secret \
PUBLIC_BASE_URL=https://html.yoursite.com \
./target/release/html-hoster
```

Run it from `apps/api`, because it reads the landing page from `./public`.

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

cd html-hoster/apps/api
API_KEY=dev APP_ENV=development cargo run
cargo test
```

`parity/run.ts` compares this server with the original Bun one. Run it after a change to the HTTP or MCP behavior; its header explains how.

### Project structure

```
apps/api/             # the hosting API (Rust)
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
  public/
    index.html        # landing page
    assets/           # static assets (logo, etc.)
    i18n/             # translation files (pt.json, en.json, ...)
  parity/run.ts       # compares this server with the original Bun one
apps/companion/       # desktop companion app (Tauri)
```

### Adding a translation

1. Copy `apps/api/public/i18n/en.json` → `apps/api/public/i18n/{lang}.json`
2. Translate all values (keep keys and `_meta.lang` / `_meta.flag` correct)
3. Set `_meta.contributor` to your GitHub username
4. Open a PR — the language switcher picks it up automatically

### Guidelines

- Keep changes minimal and focused — one thing per PR
- No new dependencies without discussion
- Code must pass `cargo fmt --check` and `cargo clippy -- -D warnings`
- New routes go through `PagePath` for anything user-supplied
- Test the three modes (`development`, `demo`, `production`) if touching startup or middleware

---

## License

MIT — see [LICENSE](LICENSE).  
Made by [Antônio Miranda](https://antmiranda.dev).
