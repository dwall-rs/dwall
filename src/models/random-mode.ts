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
 * Why the random stage is not live: an unsaved or empty pool needs saving, a stopped
 * engine needs starting, and an unchecked status is still unknown (null).
 */
export const randomInactiveReason = (state: {
  applied: boolean;
  savedCount: number;
  engineChecked: boolean;
  engineRunning: boolean;
}): RandomInactiveReason => {
  if (!state.applied || state.savedCount === 0) return "inactive";
  if (!state.engineChecked) return null;
  return state.engineRunning ? null : "stopped";
};
