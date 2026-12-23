export interface PageProtection {
  /** bcrypt/argon2 hash (Bun.password format). Never sent to clients. */
  password_hash: string;
  /** ISO timestamp of the last password change; versions the unlock cookie. */
  password_updated_at: string;
}

export interface PageMeta {
  path: string;
  updated_at: string;
  password_hash?: string | null;
  password_updated_at?: string | null;
}

export interface StorageDriver {
  /**
   * Write HTML content for the given normalized path.
   * `protection` is stored with the metadata; pass null for a public page.
   */
  write(path: string, html: string, protection?: PageProtection | null): Promise<void>;

  /** Read HTML for the given normalized path. Returns null if not found. */
  read(path: string): Promise<string | null>;

  /** Return metadata, or null if not found. */
  stat(path: string): Promise<PageMeta | null>;

  /** Delete page. Returns true if it existed. */
  remove(path: string): Promise<boolean>;

  /** List all published pages. */
  list(): Promise<PageMeta[]>;
}
