import { Hono } from "hono";
import type { Context } from "hono";
import { getCookie, setCookie } from "hono/cookie";
import fs from "node:fs/promises";
import path from "node:path";
import { config } from "../config.js";
import { create_storage } from "../storage/index.js";
import { normalize_path } from "../utils/path.js";
import {
  clear_attempts,
  client_ip,
  is_rate_limited,
  make_unlock_token,
  register_failed_attempt,
  unlock_cookie_name,
  verify_password,
  verify_unlock_token,
} from "../utils/protection.js";
import { render_password_prompt, type PromptLocale, type PromptMessage } from "../templates/password_prompt.js";

const storage = create_storage();

const LANDING_PAGE = path.resolve("public/index.html");

export const serve_router = new Hono();

// GET / — landing page
serve_router.get("/", async (c) => {
  if (config.root_redirect) return c.redirect(config.root_redirect, 301);
  if (config.landing_disabled) return c.text("404 — not found", 404);
  try {
    const html = await fs.readFile(LANDING_PAGE, "utf-8");
    return c.body(html, 200, { "Content-Type": "text/html; charset=utf-8" });
  } catch {
    return c.text("html-hoster", 200);
  }
});

// GET /i18n/:lang.json — serve translation files
serve_router.get("/i18n/:file", async (c) => {
  const filename = c.req.param("file");
  if (!/^[a-z]{2,5}(-[A-Za-z]{2,4})?\.json$/.test(filename)) {
    return c.text("404 — not found", 404);
  }
  try {
    const content = await fs.readFile(path.resolve(`public/i18n/${filename}`), "utf-8");
    return c.body(content, 200, { "Content-Type": "application/json; charset=utf-8" });
  } catch {
    return c.text("404 — not found", 404);
  }
});

// GET /:path — public HTML serving (POST submits the password of a protected page)
serve_router.on(["GET", "POST"], "/*", async (c) => {
  const raw_path = c.req.path.replace(/^\//, "");

  if (!raw_path) {
    return c.redirect("/", 301);
  }

  let page_path: string;
  try {
    page_path = normalize_path(raw_path);
  } catch {
    // Reserved paths (e.g. /api/*) and invalid paths are simply not found here
    return c.text("404 — page not found", 404);
  }

  const meta = await storage.stat(page_path);
  if (meta?.password_hash) {
    const gate = await password_gate(c, page_path, meta);
    if (gate) return gate;
  } else if (c.req.method === "POST") {
    // Only password prompts accept a form post.
    return c.text("404 — page not found", 404);
  }

  const html = await storage.read(page_path);
  if (html === null) {
    return c.text("404 — page not found", 404);
  }

  const FAVICON_TAG = '<link rel="icon" type="image/svg+xml" href="/assets/logo.svg">';
  const injected = html.includes("</head>")
    ? html.replace("</head>", `${FAVICON_TAG}</head>`)
    : FAVICON_TAG + html;

  return c.body(injected, 200, {
    "Content-Type": "text/html; charset=utf-8",
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "SAMEORIGIN",
    "Referrer-Policy": "no-referrer",
    ...(meta?.password_hash ? { "Cache-Control": "private, no-store", "X-Robots-Tag": "noindex" } : {}),
  });
});

/**
 * Returns the password prompt while the visitor has not unlocked the page, or
 * null once they have (valid cookie, or a correct password just posted).
 */
async function password_gate(
  c: Context,
  page_path: string,
  meta: NonNullable<Awaited<ReturnType<typeof storage.stat>>>,
): Promise<Response | null> {
  const cookie_name = unlock_cookie_name(page_path);
  if (verify_unlock_token(getCookie(c, cookie_name), meta)) return null;

  const locale: PromptLocale = (c.req.header("accept-language") ?? "").toLowerCase().includes("pt") ? "pt" : "en";
  const prompt = (message?: PromptMessage) =>
    c.html(render_password_prompt({ action_url: c.req.path, locale, message }), 200, {
      "Cache-Control": "private, no-store",
      "X-Robots-Tag": "noindex",
    });

  if (c.req.method !== "POST") return prompt();

  const ip = client_ip(c.req.raw.headers);
  if (is_rate_limited(ip, page_path)) return prompt("rate_limited");

  const form = await c.req.parseBody().catch(() => null);
  const password = typeof form?.password === "string" ? form.password : "";
  if (!(await verify_password(meta, password))) {
    register_failed_attempt(ip, page_path);
    return prompt("incorrect_password");
  }

  clear_attempts(ip, page_path);
  setCookie(c, cookie_name, make_unlock_token(meta), {
    httpOnly: true,
    secure: config.app_env === "production",
    sameSite: "Lax",
    path: `/${page_path}`,
    maxAge: 60 * 60 * 12,
  });
  // Post/redirect/get, so a refresh does not resubmit the form.
  return c.redirect(c.req.path, 303);
}
