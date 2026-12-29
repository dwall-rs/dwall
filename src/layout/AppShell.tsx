// Responsibility: the window shell — one persistent sidebar, one scrollable work
// surface, global navigation shortcuts, and the overlays that belong to the window
// rather than to a page.
import { Match, Switch, createEffect, onSettled } from "solid-js";
import { TooltipProvider } from "@neut/ui/components/tooltip";
import { Toaster } from "@neut/ui/components/toast";
import { useThemeEngine } from "@/hooks/useThemeEngine";
import { onCloseRequested } from "@/ipc";
import { showsTitlebarBorder } from "@/store/ui.selectors";
import { promptClose, setView, uiStore } from "@/store/ui.store";
import { isConfigDirty, settingsStore } from "@/store/settings.store";
import { setApplied as setRandomApplied } from "@/store/random.store";
import { clsx } from "@/utils";
import { Sidebar } from "./Sidebar";
import { SettingsSaveBar } from "./SettingsSaveBar";
import { UnsavedChangesDialog } from "./UnsavedChangesDialog";
import { WallpaperView } from "@/views/WallpaperView";
import { ThemesView } from "@/views/ThemesView";
import { DisplaysView } from "@/views/DisplaysView";
import { SettingsView } from "@/views/SettingsView";

export function AppShell() {
  useThemeEngine();
  let main: HTMLElement | undefined;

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
      if (uiStore.pendingView !== null || uiStore.pendingClose) return;
      const mod = event.ctrlKey || event.metaKey;

      if (mod && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setView("themes");
        requestAnimationFrame(() =>
          document.getElementById("theme-search")?.focus(),
        );
        return;
      }

      if (mod && event.key === ",") {
        event.preventDefault();
        setView("settings");
        return;
      }

      // Alt + 1..4: the rail in keyboard form. Kept off Ctrl so it cannot collide with
      // browser shortcuts the webview may still handle.
      if (event.altKey && ["1", "2", "3", "4"].includes(event.key)) {
        event.preventDefault();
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
      if (!isConfigDirty(settingsStore)) return;
      event.preventDefault();
      promptClose();
    }).then(
      (stop) => {
        if (disposed) stop();
        else unlisten = stop;
      },
      () => {
        // Without the listener the window still closes normally, just unguarded.
      },
    );

    return () => {
      disposed = true;
      unlisten?.();
    };
  });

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
