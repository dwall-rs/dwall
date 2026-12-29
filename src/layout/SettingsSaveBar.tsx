// Responsibility: keeps unsaved settings visible from anywhere on the settings page and
// gives the page the standard Ctrl+S shortcut. Rendered by the shell so it does not
// scroll away with the section that was edited.
import { createEffect, createMemo, createSignal, Show } from "solid-js";
import { Button } from "@neut/ui/components/button";
import { t } from "@/i18n";
import {
  discardAfterWrites,
  isConfigDirty,
  saveFromShortcut,
  settingsStore,
} from "@/store/settings.store";
import { uiStore } from "@/store/ui.store";
import { LoaderCircle, Save, TriangleAlert } from "@lucide/solid";

export function SettingsSaveBar() {
  const dirty = createMemo(() => isConfigDirty(settingsStore));
  const [discarding, setDiscarding] = createSignal(false);
  const visible = createMemo(
    () =>
      uiStore.view === "settings" &&
      settingsStore.status === "ready" &&
      (dirty() || !!settingsStore.saveError),
  );

  const saveNow = () => {
    // Number fields commit on blur/Enter. Ctrl+S can arrive while one is focused;
    // blur first so the shortcut saves what the user sees, not the previous value.
    // `saveFromShortcut` flushes around the blur and only then reads dirty/saving.
    saveFromShortcut(() => {
      if (document.activeElement instanceof HTMLElement) {
        document.activeElement.blur();
      }
    });
  };

  const discardNow = async () => {
    if (discarding() || settingsStore.saving || settingsStore.movingDirectory)
      return;
    setDiscarding(true);
    try {
      // A row save or theme apply in flight updates `saved` when it lands; wait for it
      // so discarding restores the committed snapshot, not a stale one.
      await discardAfterWrites();
    } finally {
      setDiscarding(false);
    }
  };

  createEffect(
    () => uiStore.view,
    (view) => {
      if (view !== "settings") return;

      const onKeyDown = (event: KeyboardEvent) => {
        // The leave dialog owns the keyboard while it is open; Ctrl+S behind it would
        // clear the dirty state the dialog is still asking about.
        if (
          uiStore.pendingView !== null ||
          uiStore.pendingClose ||
          uiStore.pendingRestart
        )
          return;
        if (
          (event.ctrlKey || event.metaKey) &&
          event.key.toLowerCase() === "s"
        ) {
          event.preventDefault();
          saveNow();
        }
      };
      document.addEventListener("keydown", onKeyDown);
      return () => document.removeEventListener("keydown", onKeyDown);
    },
  );

  return (
    <Show when={visible()}>
      <div class="pointer-events-none fixed inset-x-0 bottom-0 z-40 flex justify-center px-6 pb-5">
        <div class="pointer-events-auto flex w-full max-w-[560px] items-center gap-3 rounded-[16px] border border-border bg-popover/95 px-4 py-3 shadow-[0_18px_50px_rgba(0,0,0,.22)] backdrop-blur-md">
          <span class="min-w-0 flex-1">
            <Show
              when={!settingsStore.saveError}
              fallback={
                <span class="flex items-center gap-1.5 text-body-sm text-destructive">
                  <TriangleAlert class="size-3.5 shrink-0" />
                  {t("settings.saveFailed")}
                </span>
              }
            >
              <span class="flex items-center gap-1.5 text-body-sm text-muted-foreground">
                <span class="size-1.5 rounded-full bg-warning animate-bdot" />
                {t("settings.unsaved")}
              </span>
            </Show>
          </span>
          <Button
            variant="ghost"
            size="sm"
            disabled={
              (!dirty() && !settingsStore.saveError) ||
              settingsStore.saving ||
              settingsStore.movingDirectory ||
              discarding()
            }
            onClick={() => void discardNow()}
          >
            {t("settings.discard")}
          </Button>
          <Button
            size="sm"
            disabled={!dirty() || settingsStore.saving}
            onClick={saveNow}
          >
            <Show
              when={settingsStore.saving}
              fallback={<Save class="size-3.5" />}
            >
              <LoaderCircle class="size-3.5 animate-spin" />
            </Show>
            {settingsStore.saving ? t("settings.saving") : t("settings.save")}
          </Button>
        </div>
      </div>
    </Show>
  );
}
