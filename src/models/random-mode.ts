// Responsibility: pure rules for the random-mode surfaces — when random is not live,
// whether a persisted draw is today's, and whether a theme can be drawn from the pool.
import type { WallpaperMode } from "@/models/config";

export type RandomInactiveReason = "inactive" | "stopped" | null;

export interface RandomDraw {
  date: string;
  theme_id: string;
}

/** Formats a local date as YYYY-MM-DD, the form the daemon writes in random_selection.json. */
export const localDateKey = (now: Date = new Date()): string => {
  const year = now.getFullYear();
  const month = String(now.getMonth() + 1).padStart(2, "0");
  const day = String(now.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
};

/**
 * Whether the persisted draw is today's. A state file left over from an earlier day is
 * not "Today's theme", even if the daemon has not replaced it yet.
 */
export const isTodaySelection = (
  selection: RandomDraw | null | undefined,
  today: string = localDateKey(),
): selection is RandomDraw =>
  !!selection && selection.theme_id !== "" && selection.date === today;

/**
 * The theme id a persisted draw contributes for today, or null when the file is from
 * another day or names no theme. The random stage and the Displays hook share this
 * rule so yesterday's file is never labelled Today's theme.
 */
export const todayDrawThemeId = (
  selection: RandomDraw | null | undefined,
  today: string = localDateKey(),
): string | null =>
  isTodaySelection(selection, today) ? selection.theme_id : null;

/**
 * Whether the saved configuration explicitly names an empty random pool.
 *
 * `null` means "all available themes", not empty. The catalog-filtered editing snapshot
 * is not used here: it can be empty merely because the catalog has not loaded or does
 * not list a theme the daemon can still apply.
 */
export const isConfiguredPoolEmpty = (
  mode: WallpaperMode | null | undefined,
): boolean => {
  if (mode?.mode !== "random" || mode.pool === null) return false;
  return mode.pool.length === 0;
};

export interface RandomCandidateState {
  themeId: string;
  /** Raw saved pool; `null` means every available theme. */
  pool: string[] | null;
  catalogReady: boolean;
  /** Ids the catalog lists (built-ins plus validated custom themes). */
  knownIds: ReadonlySet<string>;
  /** Ids in the catalog that are installed and can be applied. */
  availableIds: ReadonlySet<string>;
}

/**
 * Whether the daemon can draw `themeId` under the saved configuration.
 *
 * The raw saved pool is the daemon's pool rule. A pool naming themes restricts the draw
 * to them; `null` means every available theme, so membership cannot be checked. When
 * the catalog is ready it can also rule out an entry it lists as not installed, but a
 * theme the catalog does not list at all may still be a curated or legacy theme on disk
 * that the daemon accepts, so it is not rejected.
 */
export const isRandomCandidate = (state: RandomCandidateState): boolean => {
  if (state.pool !== null && !state.pool.includes(state.themeId)) {
    return false;
  }
  if (
    state.catalogReady &&
    state.knownIds.has(state.themeId) &&
    !state.availableIds.has(state.themeId)
  ) {
    return false;
  }
  return true;
};

/**
 * Why the random stage is not live: random mode is not applied, or the saved config
 * explicitly names an empty pool (both need saving a pool); a stopped engine needs
 * starting; an unchecked status is still unknown (null). The raw saved pool is used,
 * not the catalog-filtered editing snapshot: that snapshot can be empty while the
 * catalog has not loaded or does not list a theme the daemon can still apply.
 */
export const randomInactiveReason = (state: {
  applied: boolean;
  poolIsEmpty: boolean;
  engineChecked: boolean;
  engineRunning: boolean;
}): RandomInactiveReason => {
  if (!state.applied || state.poolIsEmpty) return "inactive";
  if (!state.engineChecked) return null;
  return state.engineRunning ? null : "stopped";
};
