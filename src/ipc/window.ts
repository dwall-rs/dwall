import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

import type { ColorScheme } from "./types";

export const showWindow = async (label: string) =>
  invoke<void>("show_window", { label });

export const openUrl = async (url: string) => invoke<void>("open_url", { url });

/**
 * Paints the window's title bar for `colorMode`.
 *
 * `followWindowsTheme` hands the caption back to Windows instead of matching Dwall's
 * background; the backend decides what the running Windows version supports (see
 * `crates/dwall-settings/src/window.rs`).
 */
export const setTitlebarColorMode = async (
  colorMode: ColorScheme,
  followWindowsTheme: boolean,
) =>
  invoke<void>("set_titlebar_color_mode", {
    colorMode,
    followWindowsTheme,
  });

/**
 * Registers the window close-requested guard. Prevent the event to keep the window open
 * while the unsaved-changes dialog is answered; otherwise Tauri destroys it as usual.
 */
export const onCloseRequested = (
  handler: (event: { preventDefault: () => void }) => void | Promise<void>,
): Promise<() => void> =>
  getCurrentWindow().onCloseRequested((event) =>
    handler({ preventDefault: () => event.preventDefault() }),
  );

/** Force-closes the window once the unsaved-changes dialog has been answered. */
export const destroyWindow = (): Promise<void> => getCurrentWindow().destroy();
