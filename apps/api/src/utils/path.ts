const SAFE_SEGMENT = /^[a-zA-Z0-9_\-]+$/;

/**
 * Validates and normalizes a public page path.
 * Returns the clean path string, or throws with a descriptive message.
 *
 * Rules:
 *  - No empty segments
 *  - Each segment: alphanumeric, hyphens, underscores only
 *  - Max 5 segments deep
 *  - Cannot start with "api" (reserved)
 */
export function normalize_path(raw: string): string {
  if (!raw || typeof raw !== "string") {
    throw new PathError("Path must be a non-empty string");
  }

  // Strip leading/trailing slashes and collapse duplicates
  const cleaned = raw.replace(/\/+/g, "/").replace(/^\/|\/$/g, "");

  if (!cleaned) {
    throw new PathError("Path is empty after normalization");
  }

  const segments = cleaned.split("/");

  if (segments.length > 5) {
    throw new PathError("Path too deep (max 5 segments)");
  }

  for (const seg of segments) {
    if (!seg) throw new PathError("Path contains empty segment");
    if (seg === "." || seg === "..") throw new PathError("Path traversal not allowed");
    if (!SAFE_SEGMENT.test(seg)) {
      throw new PathError(`Invalid characters in segment: "${seg}"`);
    }
  }

  if (segments[0].toLowerCase() === "api") {
    throw new PathError('Path cannot start with "api" (reserved)');
  }

  return cleaned;
}

// Paths taken by the server's own routes: a page published there is never served.
const RESERVED_EXACT = new Set(["health", "mcp"]);
const RESERVED_PREFIXES = new Set(["assets", "i18n"]);

/**
 * normalize_path plus the reserved-route check. Use it for writes only, so that
 * pages published before the check existed can still be inspected and deleted.
 */
export function normalize_publish_path(raw: string): string {
  const cleaned = normalize_path(raw);
  const first = cleaned.split("/")[0];

  if (RESERVED_EXACT.has(cleaned) || RESERVED_PREFIXES.has(first)) {
    throw new PathError(`Path "${cleaned}" is reserved by the server`);
  }

  return cleaned;
}

export class PathError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "PathError";
  }
}
