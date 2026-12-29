// Responsibility: focus a target once it exists and can actually take focus. A dialog
// being dismissed can keep the background inert for its exit animation, so a single
// animation-frame attempt is not enough on high-refresh displays.

export interface FocusWhenReadyOptions {
  find: () => HTMLElement | null;
  isFocused: (target: HTMLElement) => boolean;
  schedule: (callback: () => void) => void;
  now: () => number;
  /** How long to keep retrying while the target is absent or still inert. */
  timeoutMs?: number;
}

/**
 * Focuses the element returned by `find`, retrying on `schedule` until it is focused or
 * `timeoutMs` elapses. The deadline is time-based, not frame-counted: the retry window
 * must outlast a dialog's exit/inert cleanup at any refresh rate.
 */
export const focusWhenReady = ({
  find,
  isFocused,
  schedule,
  now,
  timeoutMs = 500,
}: FocusWhenReadyOptions): void => {
  const deadline = now() + timeoutMs;

  const attempt = () => {
    const target = find();
    if (target) {
      target.focus({ preventScroll: true });
      if (isFocused(target)) return;
    }
    if (now() < deadline) schedule(attempt);
  };

  schedule(attempt);
};
