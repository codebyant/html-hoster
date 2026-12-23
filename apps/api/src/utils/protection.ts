import { createHash, createHmac, timingSafeEqual } from "node:crypto";
import { config } from "../config.js";
import type { PageMeta, PageProtection } from "../storage/types.js";

const BCRYPT_COST = 10;
const MIN_PASSWORD = 4;
const MAX_PASSWORD = 200;
// Hashes Bun.password.verify understands: bcrypt ($2a$/$2b$/$2y$) and argon2.
const HASH_FORMAT = /^\$(2[aby]\$\d{2}\$[./A-Za-z0-9]{53}|argon2(id|i|d)\$.+)$/;

export class ProtectionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ProtectionError";
  }
}

/** What a publish request may say about the page password. */
export interface ProtectionInput {
  /** Plain password to set; null removes protection; undefined keeps what the page has. */
  password?: unknown;
  /** Pre-computed bcrypt/argon2 hash, e.g. when migrating from another host. */
  password_hash?: unknown;
}

/**
 * Works out the protection to store for a publish. A republish with no password
 * fields keeps the page's current password, so updating HTML never unlocks it.
 */
export async function resolve_protection(
  existing: PageMeta | null,
  input: ProtectionInput,
): Promise<PageProtection | null> {
  const has_password = input.password !== undefined;
  const has_hash = input.password_hash !== undefined && input.password_hash !== null;

  if (has_password && has_hash) {
    throw new ProtectionError("Send either 'password' or 'password_hash', not both");
  }

  const now = new Date().toISOString();

  if (has_hash) {
    if (typeof input.password_hash !== "string" || !HASH_FORMAT.test(input.password_hash)) {
      throw new ProtectionError("'password_hash' must be a bcrypt or argon2 hash");
    }
    return { password_hash: input.password_hash, password_updated_at: now };
  }

  if (has_password) {
    if (input.password === null || input.password === "") return null;
    if (typeof input.password !== "string") {
      throw new ProtectionError("'password' must be a string or null");
    }
    if (input.password.length < MIN_PASSWORD || input.password.length > MAX_PASSWORD) {
      throw new ProtectionError(`'password' must be ${MIN_PASSWORD} to ${MAX_PASSWORD} characters`);
    }
    const password_hash = await Bun.password.hash(input.password, { algorithm: "bcrypt", cost: BCRYPT_COST });
    return { password_hash, password_updated_at: now };
  }

  if (existing?.password_hash) {
    return {
      password_hash: existing.password_hash,
      password_updated_at: existing.password_updated_at ?? existing.updated_at,
    };
  }
  return null;
}

/** Metadata as it may leave the server: the hash is replaced by a flag. */
export function public_meta(meta: PageMeta) {
  return {
    path: meta.path,
    updated_at: meta.updated_at,
    password_protected: Boolean(meta.password_hash),
  };
}

export async function verify_password(meta: PageMeta, password: string): Promise<boolean> {
  if (!meta.password_hash || !password) return false;
  try {
    return await Bun.password.verify(password, meta.password_hash);
  } catch {
    return false;
  }
}

// ── Unlock cookie ───────────────────────────────────────────────────────────

export function unlock_cookie_name(page_path: string): string {
  const id = createHash("sha256").update(page_path).digest("hex").slice(0, 16);
  return `hh_unlock_${id}`;
}

/** Bound to the password version, so changing the password logs everyone out. */
export function make_unlock_token(meta: PageMeta): string {
  return createHmac("sha256", config.unlock_secret)
    .update(`${meta.path}:${meta.password_updated_at ?? meta.updated_at}`)
    .digest("base64url");
}

export function verify_unlock_token(token: string | undefined, meta: PageMeta): boolean {
  if (!token) return false;
  const a = Buffer.from(token);
  const b = Buffer.from(make_unlock_token(meta));
  return a.length === b.length && timingSafeEqual(a, b);
}

// ── Brute-force throttle (in memory, per IP + page) ─────────────────────────

const MAX_ATTEMPTS = 8;
const WINDOW_MS = 10 * 60 * 1000;
const attempts = new Map<string, { count: number; reset_at: number }>();

export function is_rate_limited(ip: string, page_path: string): boolean {
  const entry = attempts.get(`${ip}:${page_path}`);
  return Boolean(entry && entry.reset_at > Date.now() && entry.count >= MAX_ATTEMPTS);
}

export function register_failed_attempt(ip: string, page_path: string): void {
  const key = `${ip}:${page_path}`;
  const now = Date.now();
  const entry = attempts.get(key);
  if (!entry || entry.reset_at < now) {
    attempts.set(key, { count: 1, reset_at: now + WINDOW_MS });
    return;
  }
  entry.count += 1;
}

export function clear_attempts(ip: string, page_path: string): void {
  attempts.delete(`${ip}:${page_path}`);
}

export function client_ip(headers: Headers): string {
  const forwarded = headers.get("x-forwarded-for");
  if (forwarded) return forwarded.split(",")[0]!.trim();
  return headers.get("x-real-ip") ?? "unknown";
}
