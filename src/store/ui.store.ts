// Responsibility: view routing state and the window's own cosmetic preferences
// (persisted in the webview). The sidebar owns navigation; this store is the one
// place that knows which surface is showing.
import type { View } from "@/models/types";
import { createStore } from "solid-js";
import { isConfigDirty, settingsStore } from "./settings.store";

interface UiState {
  view: View;
  /** Whether the content area draws a border under the title bar. */
  titlebarBorder: boolean;
  /** A view requested while Settings had unsaved changes, awaiting the leave choice. */
  pendingView: View | null;
  /** Whether the window close was requested while Settings had unsaved changes. */
  pendingClose: boolean;
  /** Whether an app restart was requested while settings still had pending work. */
  pendingRestart: boolean;
}

/** What the dialog should do after the user has saved or discarded. */
export type LeaveAction = "close" | "restart" | "view" | null;

/**
 * Where the window's own preferences are remembered.
 *
 * Not `config.toml`: that file is the daemon's too, and a presentation flag would put a
 * field for one line of CSS into the model both binaries share.
 */
const TITLEBAR_BORDER_KEY = "dwall.ui.titlebar-border";

/**
 * The saved value, read synchronously so the first paint already has it — reading it in
 * an effect would show the window without the border for a frame.
 *
 * Anything other than the literals this module writes counts as "off", and a webview
 * where storage is unavailable keeps the window working instead of failing to load.
 */
const readTitlebarBorder = () => {
  try {
    return globalThis.localStorage?.getItem(TITLEBAR_BORDER_KEY) === "true";
  } catch {
    return false;
  }
};

const [uiStore, setUiStore] = createStore<UiState>({
  view: "wallpaper",
  titlebarBorder: readTitlebarBorder(),
  pendingView: null,
  pendingClose: false,
  pendingRestart: false,
});

/**
 * The surface `toggleView` returns to.
 *
 * The settings page can be opened from any of the three working surfaces (and from the
 * update notification), so closing it has to bring the user back where they were rather
 * than dumping them on the wallpaper page.
 */
let lastWorkingView: Exclude<View, "settings"> = "wallpaper";

const commitView = (view: View) => {
  if (uiStore.view !== "settings" && uiStore.view !== view) {
    lastWorkingView = uiStore.view;
  }
  setUiStore((state) => {
    state.view = view;
  });
};

/**
 * Whether leaving or closing would interrupt settings work that still has to land:
 * unsaved edits, or a theme-directory move whose new path has not been persisted yet.
 * The move patches the draft and writes the configuration only after the filesystem
 * work finishes, so the draft can still look clean while the move is in flight.
 */
const hasPendingSettingsWork = (): boolean =>
  isConfigDirty(settingsStore) || settingsStore.movingDirectory;

/**
 * Switches the surface, but stops at a confirmation when leaving Settings would hide
 * unsaved edits. The unsaved-changes dialog owns the follow-up (save, discard or stay);
 * the shell's window close handler feeds the same dialog through promptClose.
 */
const setView = (view: View) => {
  if (
    uiStore.view === "settings" &&
    view !== "settings" &&
    hasPendingSettingsWork()
  ) {
    setUiStore((state) => {
      state.pendingView = view;
      state.pendingClose = false;
      state.pendingRestart = false;
    });
    return;
  }
  commitView(view);
};

const toggleView = () =>
  setView(uiStore.view === "settings" ? lastWorkingView : "settings");

/** Opens the unsaved-changes dialog for a window close request. */
const promptClose = () =>
  setUiStore((state) => {
    state.pendingClose = true;
    state.pendingView = null;
    state.pendingRestart = false;
  });

/** Opens the unsaved-changes dialog for an app restart request (an installed update). */
const promptRestart = () =>
  setUiStore((state) => {
    // A pending navigation/close choice already owns the dialog; do not silently
    // replace its action. The update stays ready and can be restarted afterwards.
    if (state.pendingView !== null || state.pendingClose) return;
    state.pendingRestart = true;
  });

/** Dismisses the dialog and leaves the user where they are. */
const cancelLeave = () =>
  setUiStore((state) => {
    state.pendingView = null;
    state.pendingClose = false;
    state.pendingRestart = false;
  });

/**
 * Applies the choice made in the unsaved-changes dialog, after the caller has saved or
 * discarded. Tells the caller whether to destroy the window, relaunch the app, just
 * switch views, or do nothing.
 */
const finishLeave = (): LeaveAction => {
  const target = uiStore.pendingView;
  const close = uiStore.pendingClose;
  const restart = uiStore.pendingRestart;
  setUiStore((state) => {
    state.pendingView = null;
    state.pendingClose = false;
    state.pendingRestart = false;
  });
  if (target) commitView(target);
  if (restart) return "restart";
  if (close) return "close";
  return target ? "view" : null;
};

/**
 * Turns the border on or off and remembers the choice.
 *
 * The store changes first: if the webview refuses the write the toggle still applies for
 * this session, and the next start falls back to the saved value.
 */
const setTitlebarBorder = (titlebarBorder: boolean) => {
  setUiStore((state) => {
    state.titlebarBorder = titlebarBorder;
  });

  try {
    globalThis.localStorage?.setItem(
      TITLEBAR_BORDER_KEY,
      String(titlebarBorder),
    );
  } catch {
    // See above: remembering it is a convenience, not part of the toggle working.
  }
};

export {
  uiStore,
  setView,
  toggleView,
  setTitlebarBorder,
  promptClose,
  cancelLeave,
  finishLeave,
  hasPendingSettingsWork,
  promptRestart,
};
