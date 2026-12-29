// Responsibility: pure mapping from the Rust theme catalog to the UI theme model. No store/i18n access.
import type { CatalogTheme } from "@/ipc";
import type { Theme } from "./types";

/**
 * A catalog entry as the UI model.
 *
 * Only a catalog theme can need downloading: a custom theme exists on disk by
 * construction, and Rust decides whether a catalog theme's frames are there.
 */
/**
 * One model per catalog entry, reused while the fields the UI reads are unchanged.
 *
 * `<For>` keys rows by item reference, so a fresh object per call remounted every tile
 * — and refetched every thumbnail — whenever an unrelated signal (the search box)
 * recomputed the list. Keyed weakly, so an entry that leaves the store is collected
 * with its model.
 */
const models = new WeakMap<CatalogTheme, Theme>();

const toTheme = (theme: CatalogTheme): Theme => {
  const needsDownload = theme.source === "catalog" && !theme.installed;
  const cached = models.get(theme);
  if (
    cached &&
    cached.id === theme.id &&
    cached.name === theme.name &&
    cached.needsDownload === needsDownload
  ) {
    return cached;
  }

  const mapped: Theme = { id: theme.id, name: theme.name, needsDownload };
  models.set(theme, mapped);
  return mapped;
};

/** Theme list (from the Rust catalog). */
export const themeList = (themes: CatalogTheme[]): Theme[] =>
  themes.map(toTheme);

/** Display names that belong to more than one catalog entry. */
export const duplicateThemeNames = (
  themes: ReadonlyArray<{ name: string }>,
): Set<string> => {
  const counts = new Map<string, number>();
  for (const theme of themes) {
    counts.set(theme.name, (counts.get(theme.name) ?? 0) + 1);
  }
  return new Set(
    [...counts].filter(([, count]) => count > 1).map(([name]) => name),
  );
};

/**
 * Whether the entry's display name is shared with another entry. The UI then shows its
 * id, so two different themes with the same name can be told apart.
 */
export const themeNameIsShared = (
  themes: ReadonlyArray<{ id: string; name: string }>,
  id: string | undefined,
): boolean => {
  if (!id) return false;
  const entry = themes.find((theme) => theme.id === id);
  return !!entry && duplicateThemeNames(themes).has(entry.name);
};

/**
 * The label the UI uses for a theme. When another catalog entry shares its display
 * name and the id differs from the name, include the id so the two choices can be
 * told apart.
 */
export const themeDisplayLabel = (
  themes: ReadonlyArray<{ id: string; name: string }>,
  theme: { id: string; name: string } | undefined,
): string => {
  if (!theme) return "";
  return themeNameIsShared(themes, theme.id) && theme.id !== theme.name
    ? `${theme.name} (${theme.id})`
    : theme.name;
};

/**
 * Whether a theme matches the library search query. Both the display name and the id
 * (the custom directory name) match, case-insensitively; an empty or whitespace-only
 * query matches everything.
 */
export const themeMatchesQuery = (
  theme: { id: string; name: string },
  query: string,
): boolean => {
  const q = query.trim().toLowerCase();
  return (
    q === "" ||
    theme.name.toLowerCase().includes(q) ||
    theme.id.toLowerCase().includes(q)
  );
};

/**
 * Look up a theme by id:
 * - present in the catalog → return the catalog entry;
 * - id set but not in the catalog → use the id as the name (possibly a custom/installed theme);
 * - id empty → fall back to the catalog's first theme.
 */
export const themeById = (
  themes: CatalogTheme[],
  id: string | undefined,
): Theme => {
  if (id) {
    const found = themes.find((t) => t.id === id);
    // Not in the catalog means it cannot be downloaded from the library, whatever
    // is on disk: the stage checks the frames itself before offering anything.
    return found ? toTheme(found) : { id, name: id, needsDownload: false };
  }
  const first = themes[0];
  return first
    ? toTheme(first)
    : { id: "default", name: "—", needsDownload: false };
};
