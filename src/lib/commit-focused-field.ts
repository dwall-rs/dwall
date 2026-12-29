// Responsibility: commit the focused settings field before a guard checks the draft —
// blur fires the native change handler, flush applies its store write, then focus returns
// so a following dialog's focus trap captures and restores the control.
import { flush } from "solid-js";

export interface FocusableControl {
  blur?: () => void;
  focus?: (options?: FocusOptions) => void;
  isConnected?: boolean;
}

export interface CommitFocusedFieldOptions {
  activeElement?: FocusableControl | null;
  flush?: () => void;
}

export const commitFocusedField = (
  options: CommitFocusedFieldOptions = {},
): void => {
  const active: FocusableControl | null =
    options.activeElement !== undefined
      ? options.activeElement
      : typeof document !== "undefined"
        ? (document.activeElement as FocusableControl | null)
        : null;
  const flushWrites = options.flush ?? flush;

  if (active && typeof active.blur === "function") {
    active.blur();
    flushWrites();
    if (active.isConnected !== false && typeof active.focus === "function") {
      active.focus({ preventScroll: true });
    }
    return;
  }

  flushWrites();
};
