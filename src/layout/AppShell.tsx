// Responsibility: the window shell — one persistent sidebar, one scrollable work
// surface, global navigation shortcuts, and the overlays that belong to the window
// rather than to a page.
import { Match, Switch, createEffect, flush, onSettled } from "solid-js";
import { TooltipProvider } from "@neut/ui/components/tooltip";
import { Toaster } from "@neut/ui/components/toast";
import { useThemeEngine } from "@/hooks/useThemeEngine";
import { onCloseRequested } from "@/ipc";
import { showsTitlebarBorder } from "@/store/ui.selectors";
import {
  hasPendingSettingsWork,
  promptClose,
  setView,
  uiStore,
} from "@/store/ui.store";
import { settingsStore } from "@/store/settings.store";
import { setApplied as setRandomApplied } from "@/store/random.store";
import { clsx, logger } from "@/utils";
import { focusWhenReady } from "@/lib/focus-when-ready";
import { Sidebar } from "./Sidebar";
import { SettingsSaveBar } from "./SettingsSaveBar";
import { UnsavedChangesDialog } from "./UnsavedChangesDialog";
import { WallpaperView } from "@/views/WallpaperView";
import { ThemesView } from "@/views/ThemesView";
import { DisplaysView } from "@/views/DisplaysView";
import { SettingsView } from "@/views/SettingsView";

const log = logger.child("shell");

export function AppShell() {
  useThemeEngine();
  let main: HTMLElement | undefined;
  let focusThemeSearch = false;

  // Fields patch the draft on blur/change. Commit the focused field before a shortcut
  // navigates or closes, so typed text cannot slip past the unsaved-changes guard.
  const commitFocusedField = () => {
    const focused = document.activeElement;
    if (focused instanceof HTMLElement) {
      focused.blur();
      flush();
      // The value is committed now; put focus back before a dialog can mount so its
      // focus trap captures this control and returns focus to it on Keep editing.
      if (focused.isConnected) focused.focus({ preventScroll: true });
      return;
    }
    flush();
  };

  // Focus the theme search once Themes has painted. The leave dialog keeps the app
  // inert through its exit animation, so retry for a time window rather than a fixed
  // number of frames (which expires sooner on high-refresh displays).
  const focusThemeSearchNow = () =>
    focusWhenReady({
      find: () => document.getElementById("theme-search"),
      isFocused: (target) => document.activeElement === target,
      schedule: (callback) => requestAnimationFrame(callback),
      now: () => performance.now(),
    });

  // The shell owns one scroll container, so a surface would otherwise open at the
  // scroll offset the previous one left behind.
  createEffect(
    () => uiStore.view,
    () => {
      requestAnimationFrame(() => {
        if (main) main.scrollTop = 0;
      });
    },
  );

  // A successful fixed-mode apply must not leave the random pool looking applied.
  createEffect(
    () => settingsStore.saved?.wallpaper_mode?.mode,
    (mode) => {
      setRandomApplied(mode === "random");
    },
  );

  onSettled(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // The leave dialog is modal: navigation shortcuts must not change the view or
      // replace the pending leave choice while it is open.
      if (
        uiStore.pendingView !== null ||
        uiStore.pendingClose ||
        uiStore.pendingRestart
      )
        return;
      const mod = event.ctrlKey || event.metaKey;

      if (mod && event.key.toLowerCase() === "k") {
        event.preventDefault();
        commitFocusedField();
        if (uiStore.view === "themes") {
          focusThemeSearchNow();
          return;
        }
        focusThemeSearch = true;
        setView("themes");
        return;
      }

      if (mod && event.key === ",") {
        event.preventDefault();
        commitFocusedField();
        setView("settings");
        return;
      }

      // Alt + 1..4: the rail in keyboard form. Kept off Ctrl so it cannot collide with
      // browser shortcuts the webview may still handle.
      if (event.altKey && ["1", "2", "3", "4"].includes(event.key)) {
        event.preventDefault();
        commitFocusedField();
        setView(
          (["wallpaper", "themes", "displays", "settings"] as const)[
            Number(event.key) - 1
          ],
        );
      }
    };

    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  });

  // The window's own close button gets the same guard as leaving Settings: a close
  // with unsaved settings opens the dialog instead of dropping the draft silently.
  onSettled(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void onCloseRequested((event) => {
      commitFocusedField();
      if (!hasPendingSettingsWork()) return;
      event.preventDefault();
      promptClose();
    }).then(
      (stop) => {
        if (disposed) stop();
        else unlisten = stop;
      },
      (error) => {
        // Without the listener the window still closes normally, just unguarded; the
        // log is the only trace that the guard could not be installed.
        log.warn("Failed to register the window close guard", error);
      },
    );

    return () => {
      disposed = true;
      unlisten?.();
    };
  });

  // Ctrl+K asks for the theme search once Themes is actually on screen; when unsaved
  // settings hold the navigation in the dialog, wait for the choice that commits it.
  createEffect(
    () => ({ view: uiStore.view, pendingView: uiStore.pendingView }),
    ({ view, pendingView }) => {
      if (view === "themes" && focusThemeSearch) {
        focusThemeSearch = false;
        focusThemeSearchNow();
      } else if (pendingView !== "themes") {
        focusThemeSearch = false;
      }
    },
  );

  return (
    <TooltipProvider delay={300}>
      <div
        class={clsx(
          "relative z-10 flex h-screen overflow-hidden bg-background",
          showsTitlebarBorder() && "border-t border-border",
        )}
      >
        <Sidebar />
        <main
          ref={(el) => {
            main = el;
          }}
          data-scroll-root
          class="relative min-w-0 flex-1 overflow-y-auto"
        >
          <div class="min-h-full">
            <Switch>
              <Match when={uiStore.view === "wallpaper"}>
                <WallpaperView />
              </Match>
              <Match when={uiStore.view === "themes"}>
                <ThemesView />
              </Match>
              <Match when={uiStore.view === "displays"}>
                <DisplaysView />
              </Match>
              <Match when={uiStore.view === "settings"}>
                <SettingsView />
              </Match>
            </Switch>
          </div>
        </main>
      </div>
      <SettingsSaveBar />
      <UnsavedChangesDialog />
      <Toaster position="bottom-right" offset={{ bottom: 88, right: 24 }} />
    </TooltipProvider>
  );
}
