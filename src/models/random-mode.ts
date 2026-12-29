// Responsibility: pure rules for the random-mode surfaces — when random is not live and
// whether a persisted draw belongs to today's local date.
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
 * Why the random stage is not live: random mode is not applied or a ready catalog has
 * an empty saved pool (both need saving a pool), a stopped engine needs starting, and
 * an unchecked status is still unknown (null). An unloaded catalog also yields null for
 * an empty pool: the saved pool is derived from available themes, so before the catalog
 * arrives an empty list is not evidence that the configured pool is empty.
 */
export const randomInactiveReason = (state: {
  applied: boolean;
  savedCount: number;
  catalogReady: boolean;
  engineChecked: boolean;
  engineRunning: boolean;
}): RandomInactiveReason => {
  if (!state.applied) return "inactive";
  if (state.catalogReady && state.savedCount === 0) return "inactive";
  if (!state.engineChecked) return null;
  return state.engineRunning ? null : "stopped";
};
