import { fetch as tauriFetch } from "@tauri-apps/plugin-http";
import { getApiClient } from "../../shared/api/client";
import { ApiError } from "../../shared/api/errors";
import i18next from "../../shared/lib/i18n";
import { pageSchema, pagesResponseSchema, type Page } from "./pages.schema";
import { pathToSegment } from "../../shared/lib/validation";

export async function listPages(): Promise<Page[]> {
  const api = await getApiClient();
  const raw = await api.get("pages").json();
  return pagesResponseSchema.parse(raw).pages;
}

export async function uploadPage(path: string, file: File): Promise<{ url: string; path: string }> {
  const api = await getApiClient();
  const segment = pathToSegment(path);
  const form = new FormData();
  form.append("file", file);
  const raw = await api.post(`pages/${segment}`, { body: form }).json();
  return raw as { url: string; path: string };
}

export async function deletePage(path: string): Promise<void> {
  const api = await getApiClient();
  const segment = pathToSegment(path);
  await api.delete(`pages/${segment}`);
}

/** Fresh metadata from the server, or null when the page does not exist. */
async function getPageMeta(path: string): Promise<Page | null> {
  const api = await getApiClient();
  try {
    return pageSchema.parse(await api.get(`pages/${pathToSegment(path)}`).json());
  } catch (err) {
    if (err instanceof ApiError && err.status === 404) return null;
    throw err;
  }
}

/**
 * Rename: fetch HTML from public URL, PUT to new path, DELETE old path.
 * The public URL comes from the page's url field (no auth needed for reading).
 *
 * Password-protected pages are refused: their public URL answers 200 with the
 * password prompt, so the prompt would replace the real page.
 */
export async function renamePage(
  oldPath: string,
  newPath: string,
  publicUrl: string
): Promise<{ url: string; path: string }> {
  const oldSegment = pathToSegment(oldPath);
  const newSegment = pathToSegment(newPath);
  // Same page (e.g. "/foo" and "/foo/"): the final DELETE would remove it.
  if (newSegment === oldSegment) return { url: publicUrl, path: oldSegment };

  // Fetch the HTML from the public URL (no auth)
  const res = await (tauriFetch as typeof fetch)(publicUrl, { method: "GET" });
  if (!res.ok) throw new Error(`Could not fetch existing page HTML (${res.status})`);
  const html = await res.text();

  // Ask the server instead of trusting the cached list, and only after reading
  // the HTML, so a password set in the meantime is still noticed.
  const source = await getPageMeta(oldPath);
  if (source?.password_protected) throw new Error(i18next.t("editPath.passwordProtected"));

  // Publishing over a protected page would destroy its content.
  const target = await getPageMeta(newPath);
  if (target?.password_protected) throw new Error(i18next.t("editPath.targetPasswordProtected"));

  // Upload to new path as JSON
  const api = await getApiClient();
  const result = await api
    .put(`pages/${newSegment}`, { json: { html } })
    .json() as { url: string; path: string };

  // Delete old path
  await api.delete(`pages/${oldSegment}`);

  return result;
}
