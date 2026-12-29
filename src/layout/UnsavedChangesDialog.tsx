// Responsibility: guard leaving Settings, closing the window or restarting the app while
// the settings draft has unsaved changes, and offer the three honest ways out: stay,
// discard, or save first.
import { Show, createEffect, createSignal } from "solid-js";
import { Button } from "@neut/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@neut/ui/components/dialog";
import { toast } from "@neut/ui/components/toast";
import { LoaderCircle, Save, TriangleAlert } from "@lucide/solid";
import { t } from "@/i18n";
import { destroyWindow } from "@/ipc";
import {
  discardAfterWrites,
  save,
  settingsStore,
} from "@/store/settings.store";
import { cancelLeave, finishLeave, uiStore } from "@/store/ui.store";
import { completePendingUpdate } from "@/store/update.store";

export function UnsavedChangesDialog() {
  const [active, setActive] = createSignal<"save" | "discard" | null>(null);
  const [failure, setFailure] = createSignal<string | null>(null);
  const open = () =>
    uiStore.pendingView !== null ||
    uiStore.pendingClose ||
    uiStore.pendingRestart;
  const busy = () => active() !== null;
  const restarting = () => uiStore.pendingRestart;

  // The dialog shows only the failure of the save it just attempted, not an error an
  // earlier apply or directory move left on the page; opening it starts from clean.
  createEffect(
    () => open(),
    (isOpen) => {
      if (isOpen) setFailure(null);
    },
  );

  const visit = (mode: "save" | "discard") => {
    if (busy() || settingsStore.saving || settingsStore.movingDirectory) return;
    setActive(mode);
    setFailure(null);
    void (async () => {
      try {
        if (mode === "discard") {
          // A row save or theme apply in flight updates `saved` when it lands; wait
          // for it so discarding restores the committed snapshot, not the stale one.
          await discardAfterWrites();
        } else if (!(await save())) {
          // The failed write is shown in the dialog and the user is still on the page.
          setFailure(settingsStore.saveError ?? t("common.operationFailed"));
          return;
        }

        const action = finishLeave();
        if (action === "close") {
          try {
            await destroyWindow();
          } catch (e) {
            toast.error(t("common.operationFailed"), {
              description: String(e),
            });
          }
        } else if (action === "restart") {
          await completePendingUpdate();
        }
      } finally {
        setActive(null);
      }
    })();
  };

  return (
    <Dialog
      open={open()}
      onOpenChange={(next) => {
        if (!next && !busy()) cancelLeave();
      }}
    >
      <DialogContent class="max-w-105">
        <DialogHeader>
          <DialogTitle>
            {restarting()
              ? t("settings.restartTitle")
              : t("settings.leaveTitle")}
          </DialogTitle>
          <DialogDescription>
            {restarting() ? t("settings.restartBody") : t("settings.leaveBody")}
          </DialogDescription>
        </DialogHeader>

        <Show when={failure()}>
          {(error) => (
            <div class="flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive-dim px-3 py-2 text-label leading-relaxed text-destructive">
              <TriangleAlert class="mt-0.5 size-3.5 shrink-0" />
              <p data-selectable class="min-w-0 wrap-break-word">
                {error()}
              </p>
            </div>
          )}
        </Show>

        <DialogFooter>
          <Button
            variant="ghost"
            disabled={busy()}
            onClick={() => cancelLeave()}
          >
            {t("settings.leaveStay")}
          </Button>
          <Button
            variant="outline"
            disabled={
              busy() || settingsStore.saving || settingsStore.movingDirectory
            }
            onClick={() => visit("discard")}
          >
            <Show when={active() === "discard"} fallback={null}>
              <LoaderCircle class="size-3.5 animate-spin" />
            </Show>
            {t("settings.leaveDiscard")}
          </Button>
          <Button
            disabled={
              busy() || settingsStore.saving || settingsStore.movingDirectory
            }
            onClick={() => visit("save")}
          >
            <Show
              when={active() === "save"}
              fallback={<Save class="size-3.5" />}
            >
              <LoaderCircle class="size-3.5 animate-spin" />
            </Show>
            {t("settings.leaveSave")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
