// Responsibility: remember the last non-empty random pool so a switch to fixed mode
// does not silently throw a curated pool away.

const KEY = "random-pool";

const isStringArray = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every((id) => typeof id === "string");

const storage = (): Storage | null => {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    // A webview with storage disabled throws on access, not only on use.
    return null;
  }
};

/**
 * The last pool saved in random mode, or `null` when nothing usable was stored.
 *
 * The pool is part of the random variant of `wallpaper_mode`, so switching to fixed
 * mode writes the variant away; this separate copy is what lets the window restore it
 * on the next load instead of seeding the pool with every installed theme.
 */
export const rememberedPool = (): string[] | null => {
  try {
    const raw = storage()?.getItem(KEY);
    if (!raw) return null;

    const parsed: unknown = JSON.parse(raw);
    return isStringArray(parsed) && parsed.length > 0 ? parsed : null;
  } catch {
    return null;
  }
};

/** Forgets the remembered pool, for a configuration that explicitly means all themes. */
export const clearRememberedPool = (): void => {
  try {
    storage()?.removeItem(KEY);
  } catch {
    // Nothing to do: without storage there is no remembered copy either.
  }
};
/**
 * Remembers a pool that was saved (or loaded) in random mode.
 *
 * An empty list never replaces a remembered one: the save path refuses an empty pool,
 * so an empty value is only a corrupt leftover.
 */
export const rememberPool = (pool: string[]): void => {
  if (pool.length === 0) return;

  try {
    storage()?.setItem(KEY, JSON.stringify(pool));
  } catch {
    // Quota errors or disabled storage: the config still carries the pool while random
    // mode is applied, so this is only the cross-fixed-mode copy.
  }
};
