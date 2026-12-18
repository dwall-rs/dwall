// Responsibility: apply the appearance intent to data-theme; skip the transition when the value is unchanged, swallow AbortError, and keep StrictMode noise out. Also matches the window's title bar to that appearance.
import { themeStore, setResolved } from "@/store/theme.store";
import { settingsStore } from "@/store/settings.store";
import { setTitlebarColorMode } from "@/ipc";
import type { ColorScheme } from "@/ipc";
import { logger } from "@/utils";
import { createEffect } from "solid-js";
import type { ResolvedTheme, ThemeMode } from "~/models/types";

const log = logger.child("theme");

export function useThemeEngine() {
  let lastApplied: ResolvedTheme | null = null;

  // The title bar belongs to the appearance: Dwall's own background colour, or the one the
  // Windows theme asks for. Waiting for the config keeps a first paint from being undone a
  // moment later by the stored preference.
  createEffect(
    // Compute: both inputs the title bar depends on, read reactively.
    () => {
      const config = settingsStore.config;
      if (!config) return null;

      return {
        colorMode: (themeStore.resolved === "dark"
          ? "DARK"
          : "LIGHT") as ColorScheme,
        followsWindowsTheme: config.title_bar_color_follows_windows_theme,
      };
    },
    (mode) => {
      if (!mode) return;

      // Windows 11 matches the colour; on Windows 10 only the light/dark side follows, which
      // the backend handles.
      void setTitlebarColorMode(mode.colorMode, mode.followsWindowsTheme).catch(
        (error) => log.warn("Failed to set the title bar colour", error),
      );
    },
  );

  // The reader's own appearance: a fixed mode is applied as is, "system" follows the media
  // query and re-applies when it changes.
  createEffect(
    () => themeStore.mode,
    (mode: ThemeMode) => {
      const mql = window.matchMedia("(prefers-color-scheme: dark)");

      const apply = () => {
        const resolved =
          mode === "system" ? (mql.matches ? "dark" : "light") : mode;

        // Skip the transition when the target value is unchanged: saves a pointless animation and avoids AbortError from StrictMode's double run
        if (lastApplied === resolved) {
          setResolved(resolved);
          return;
        }
        lastApplied = resolved;

        const run = () => {
          document.documentElement.setAttribute("data-theme", resolved);
          setResolved(resolved);
        };

        const doc = document as Document & {
          startViewTransition?: (cb: () => void) => {
            ready: Promise<void>;
            finished: Promise<void>;
          };
        };
        if (doc.startViewTransition) {
          try {
            // A transition interrupted by a later switch is harmless. Both promises
            // reject with AbortError in that case — `ready` as well as `finished` — and
            // an unhandled rejection surfaces in the console even though the UI is fine.
            const transition = doc.startViewTransition(run);
            transition.ready.catch(() => {});
            transition.finished.catch(() => {});
          } catch {
            run();
          }
        } else {
          run();
        }
      };

      apply();
      mql.addEventListener("change", apply);

      return () => mql.removeEventListener("change", apply);
    },
  );
}
