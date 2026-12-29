// Responsibility: guard leaving Settings or closing the window while the settings draft
// has unsaved changes, and offer the three honest ways out: stay, discard, or save first.
import { Show, createSignal } from "solid-js";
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
import { discard, save, settingsStore } from "@/store/settings.store";
import { cancelLeave, finishLeave, uiStore } from "@/store/ui.store";

export function UnsavedChangesDialog() {
  const [busy, setBusy] = createSignal(false);
  const open = () => uiStore.pendingView !== null || uiStore.pendingClose;

  const visit = (mode: "save" | "discard") => {
    if (busy()) return;
    setBusy(true);
    void (async () => {
      try {
        if (mode === "discard") {
          discard();
        } else if (!(await save())) {
          // The failed write is shown in the dialog and the user is still on the page.
          return;
        }

        const closing = finishLeave();
        if (closing) {
          try {
            await destroyWindow();
          } catch (e) {
            toast.error(t("common.operationFailed"), {
              description: String(e),
            });
          }
        }
      } finally {
        setBusy(false);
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
          <DialogTitle>{t("settings.leaveTitle")}</DialogTitle>
          <DialogDescription>{t("settings.leaveBody")}</DialogDescription>
        </DialogHeader>

        <Show when={settingsStore.saveError}>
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
            disabled={busy()}
            onClick={() => visit("discard")}
          >
            {t("settings.leaveDiscard")}
          </Button>
          <Button
            disabled={busy() || settingsStore.saving}
            onClick={() => visit("save")}
          >
            <Show when={busy()} fallback={<Save class="size-3.5" />}>
              <LoaderCircle class="size-3.5 animate-spin" />
            </Show>
            {t("settings.leaveSave")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
