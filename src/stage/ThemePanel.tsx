// Responsibility: the fixed-mode control deck — what is selected, whether it is
// live, and the one commit action for this scope.
import { createSignal, Show } from "solid-js";
import { Button } from "@neut/ui/components/button";
import { plural, t } from "@/i18n";
import type { Theme } from "@/models/types";
import {
  applyScope,
  fixedStore,
  isApplied,
  isConfiguredTheme,
  liveThemeForMon,
  scopeKey,
  stopScope,
} from "@/store/fixed.store";
import { monitorById, themeById, themeLabel } from "@/store/catalog.selectors";
import { clsx } from "@/utils";
import {
  ArrowRight,
  Images,
  LoaderCircle,
  Monitor,
  Square,
} from "@lucide/solid";

interface Props {
  theme: Theme;
  frameCount: number;
  /** True while the frame list is still loading, before a count is known. */
  loading?: boolean;
  onChangeTheme: () => void;
}

export function ThemePanel(props: Props) {
  const [busy, setBusy] = createSignal(false);
  const scope = () => scopeKey();
  const scopeName = () =>
    monitorById(scope())?.name ?? t("workspace.allDisplays");
  const configured = () => isConfiguredTheme(scope());
  const applied = () => isApplied(scope());
  const liveThemeId = () => liveThemeForMon(scope());
  const liveThemeName = () => {
    const id = liveThemeId();
    return id ? themeLabel(themeById(id)) : undefined;
  };
  const viewingLive = () => liveThemeId() === props.theme.id;
  // A stop applies to the live mapping, so it is only offered when the previewed
  // theme and panel shape both describe that live mapping.
  const canStop = () =>
    applied() &&
    viewingLive() &&
    fixedStore.allUnified === fixedStore.configUnified;
  const installed = () => !props.theme.needsDownload && props.frameCount > 0;
  const pending = () => !!props.loading && !props.theme.needsDownload;
  const disabled = () => busy() || fixedStore.applying;

  const applyDraft = async () => {
    if (disabled()) return;
    setBusy(true);
    try {
      // Apply the theme this panel shows, including the catalog preview when no
      // selection exists yet. The store must not guess a different fallback.
      await applyScope(scope(), props.theme.id);
    } finally {
      setBusy(false);
    }
  };

  const stopLive = async () => {
    if (disabled()) return;
    setBusy(true);
    try {
      await stopScope(scope());
    } finally {
      setBusy(false);
    }
  };

  const status = () => {
    if (applied() && viewingLive()) {
      return {
        tone: "text-success-strong",
        dot: "bg-success",
        text: t("workspace.liveOn", { name: scopeName() }),
      };
    }
    if (configured() && viewingLive()) {
      return {
        tone: "text-muted-foreground",
        dot: "bg-muted-foreground",
        text: t("workspace.readyOn", { name: scopeName() }),
      };
    }
    if (liveThemeName()) {
      return {
        tone: "text-muted-foreground",
        dot: applied() ? "bg-success" : "bg-muted-foreground",
        text: t(
          applied() ? "workspace.livePreview" : "workspace.readyPreview",
          {
            live: liveThemeName() ?? "",
            preview: themeLabel(props.theme),
          },
        ),
      };
    }
    return {
      tone: "text-muted-foreground",
      dot: "bg-border-2",
      text: t("workspace.previewOnly"),
    };
  };

  return (
    <section class="rounded-[16px] border border-border bg-card p-4 shadow-[0_1px_2px_rgba(0,0,0,.04)]">
      <div class="flex items-center justify-between gap-2">
        <h2 class="text-label font-semibold text-muted-foreground">
          {t("workspace.theme")}
        </h2>
        <span class="flex items-center gap-1 font-mono text-caption text-muted-foreground">
          <Monitor class="size-3" />
          {scopeName()}
        </span>
      </div>

      <div class="mt-2.5 font-display text-title font-semibold leading-tight tracking-[-0.02em]">
        {themeLabel(props.theme)}
      </div>

      <div class="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-label text-muted-foreground">
        <Show when={!pending()} fallback={<span>{t("common.loading")}</span>}>
          <span>{plural("workspace.frameCount", props.frameCount)}</span>
          <span class="text-border-2">·</span>
          <span>
            {installed() ? t("themes.installed") : t("themes.notInstalled")}
          </span>
        </Show>
      </div>

      <div
        class={clsx(
          "mt-3 flex items-center gap-1.5 text-body-sm",
          status().tone,
        )}
      >
        <span class={clsx("size-1.5 rounded-full", status().dot)} />
        <span class="truncate">{status().text}</span>
      </div>

      <div class="mt-4 flex flex-col gap-2">
        <Show
          when={installed()}
          fallback={
            <>
              <Show when={canStop()}>
                <Button
                  variant="destructive"
                  disabled={disabled()}
                  onClick={() => void stopLive()}
                >
                  <Show
                    when={busy()}
                    fallback={<Square class="size-3 fill-current" />}
                  >
                    <LoaderCircle class="size-3.5 animate-spin" />
                  </Show>
                  {fixedStore.allUnified
                    ? t("displays.stopAll")
                    : t("displays.stopHere")}
                </Button>
              </Show>
              <Button variant="outline" onClick={props.onChangeTheme}>
                <Images class="size-3.5" />
                {t("workspace.changeTheme")}
              </Button>
            </>
          }
        >
          <Button
            variant={canStop() ? "destructive" : "primary"}
            disabled={disabled()}
            onClick={() => void (canStop() ? stopLive() : applyDraft())}
          >
            <Show
              when={busy()}
              fallback={
                canStop() ? (
                  <Square class="size-3 fill-current" />
                ) : (
                  <ArrowRight class="size-3.5" />
                )
              }
            >
              <LoaderCircle class="size-3.5 animate-spin" />
            </Show>
            {canStop()
              ? fixedStore.allUnified
                ? t("displays.stopAll")
                : t("displays.stopHere")
              : t("themes.applyTo", { name: scopeName() })}
          </Button>
          <Button variant="ghost" size="sm" onClick={props.onChangeTheme}>
            <Images class="size-3.5" />
            {t("workspace.changeTheme")}
          </Button>
        </Show>
      </div>
    </section>
  );
}
