// Responsibility: display scope — one shared theme or a theme per screen, with each
// display's applied state and a direct route to pick its wallpaper.
import { For, Show, createEffect, createMemo, createSignal } from "solid-js";
import { PageHeader } from "@/layout/PageHeader";
import { ModeToggle } from "@/layout/ModeToggle";
import { Button } from "@neut/ui/components/button";
import { Switch } from "@neut/ui/components/switch";
import { plural, t } from "@/i18n";
import { getRandomSelection } from "@/ipc";
import { reloadCatalog } from "@/store/bootstrap";
import { catalogStore } from "@/store/catalog.store";
import { monitorList, themeById } from "@/store/catalog.selectors";
import { engineStore } from "@/store/engine.store";
import {
  applyScope,
  fixedStore,
  isApplied,
  isConfiguredTheme,
  liveThemeForMon,
  selectMon,
  stopScope,
  toggleUnified,
} from "@/store/fixed.store";
import { modeStore } from "@/store/mode.store";
import { randomStore } from "@/store/random.store";
import { setView } from "@/store/ui.store";
import { ThemeThumbnail } from "@/scene/ThemeThumbnail";
import { clsx } from "@/utils";
import {
  ArrowRight,
  Monitor,
  MonitorOff,
  RefreshCw,
  Square,
} from "@lucide/solid";

export function DisplaysView() {
  const monitors = createMemo(() =>
    monitorList().filter((monitor) => monitor.id !== "all"),
  );
  const fixedMode = () => modeStore.mode === "fixed";
  // Daily random applies one theme to every display. While the engine is running
  // random mode, the cards should show that drawn theme rather than "no theme".
  const liveRandom = () =>
    randomStore.applied && engineStore.checked && engineStore.running;
  const [todayThemeId, setTodayThemeId] = createSignal<string | null>(null);
  const [todayLoading, setTodayLoading] = createSignal(false);
  createEffect(
    () => ({ live: liveRandom(), savedAt: randomStore.savedAt }),
    (query) => {
      if (!query.live) {
        setTodayThemeId(null);
        setTodayLoading(false);
        return;
      }
      let cancelled = false;
      setTodayLoading(true);
      getRandomSelection().then(
        (selection) => {
          if (cancelled) return;
          setTodayThemeId(selection?.theme_id ?? null);
          setTodayLoading(false);
        },
        () => {
          if (cancelled) return;
          setTodayThemeId(null);
          setTodayLoading(false);
        },
      );
      return () => {
        cancelled = true;
      };
    },
  );
  const showingRandom = () => liveRandom() && !!todayThemeId();
  const randomPending = () => liveRandom() && todayLoading();
  const unifiedFixedId = () => liveThemeForMon("all");
  const unifiedDisplayId = () =>
    liveRandom() ? todayThemeId() : unifiedFixedId();
  const unifiedTheme = createMemo(() => {
    const id = unifiedDisplayId();
    return id ? themeById(id) : undefined;
  });
  const unifiedFixedTheme = createMemo(() => {
    const id = unifiedFixedId();
    return id ? themeById(id) : undefined;
  });
  const appliedAll = () => isApplied("all");
  const unifiedName = () => {
    if (unifiedTheme()) return unifiedTheme()?.name ?? "";
    if (randomPending()) return t("common.loading");
    if (liveRandom()) return t("workspace.noThemeYet");
    return t("displays.noTheme");
  };

  const choose = (id: string) => {
    if (fixedStore.allUnified) toggleUnified();
    selectMon(id);
    setView("themes");
  };

  return (
    <div class="mx-auto w-full max-w-[1720px] px-7 pb-10 pt-6 animate-fade-up">
      <PageHeader title={t("nav.displays")} subtitle={t("displays.subtitle")}>
        <ModeToggle />
        <Button variant="outline" size="sm" onClick={() => setView("themes")}>
          {t("nav.themes")}
        </Button>
      </PageHeader>

      <Show when={catalogStore.status === "error"}>
        <div class="mb-6 rounded-[16px] border border-destructive/30 bg-destructive-dim px-4 py-4">
          <div class="flex items-start gap-3">
            <MonitorOff class="mt-0.5 size-4.5 shrink-0 text-destructive" />
            <div class="min-w-0 flex-1">
              <p class="text-body font-semibold">
                {t("common.operationFailed")}
              </p>
              <p
                data-selectable
                class="mt-1 font-mono text-label leading-relaxed text-destructive"
              >
                {catalogStore.error}
              </p>
            </div>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void reloadCatalog()}
            >
              <RefreshCw class="size-3.5" />
              {t("library.reload")}
            </Button>
          </div>
        </div>
      </Show>

      <Show when={modeStore.mode === "random"}>
        <div class="mb-5 rounded-[12px] border border-border bg-card/60 px-3.5 py-2.5 text-body-sm leading-relaxed text-muted-foreground">
          {t("displays.randomNote")}
        </div>
      </Show>

      <section
        class={clsx(
          "mb-6 overflow-hidden rounded-[16px] border border-border bg-card",
          { hidden: catalogStore.status === "error" },
        )}
      >
        <div class="flex flex-wrap items-center gap-4 px-4 py-4">
          <div class="grid size-9 shrink-0 place-items-center rounded-[10px] bg-accent text-primary">
            <Monitor class="size-4.5" />
          </div>
          <div class="min-w-0 flex-1">
            <div class="flex items-center gap-2">
              <h2 class="text-body font-semibold">{t("displays.unified")}</h2>
              <Show when={appliedAll() || showingRandom()}>
                <span class="rounded-full bg-success-dim px-2 py-0.5 font-mono text-caption text-success-strong">
                  {showingRandom()
                    ? t("workspace.today")
                    : t("displays.applied")}
                </span>
              </Show>
            </div>
            <p class="mt-1 max-w-[72ch] text-body-sm leading-relaxed text-muted-foreground">
              {t("displays.unifiedDesc")}
            </p>
          </div>
          <Switch
            aria-label={t("displays.unified")}
            checked={fixedStore.allUnified}
            disabled={!fixedMode() || fixedStore.applying}
            onCheckedChange={() => toggleUnified()}
          />
        </div>

        <div class="flex flex-wrap items-center gap-3 border-t border-border bg-muted/30 px-4 py-3">
          <div class="h-9 w-16 shrink-0 overflow-hidden rounded-md border border-border">
            <ThemeThumbnail
              themeId={unifiedDisplayId() ?? ""}
              fallback={
                <div class="grid h-full w-full place-items-center bg-card">
                  <Monitor class="size-4 text-muted-foreground" />
                </div>
              }
            />
          </div>
          <div class="min-w-0 flex-1">
            <div class="text-body-sm font-medium">{unifiedName()}</div>
            <div class="mt-0.5 font-mono text-caption text-muted-foreground">
              {randomPending()
                ? t("common.loading")
                : showingRandom()
                  ? t("displays.applied")
                  : appliedAll()
                    ? t("displays.applied")
                    : isConfiguredTheme("all")
                      ? t("workspace.readyOn", {
                          name: t("workspace.allDisplays"),
                        })
                      : t("displays.notApplied")}
            </div>
          </div>
          <Button
            variant="ghost"
            size="sm"
            disabled={!fixedMode() || fixedStore.applying}
            onClick={() => {
              if (!fixedStore.allUnified) toggleUnified();
              setView("themes");
            }}
          >
            {t("displays.chooseTheme")}
            <ArrowRight class="size-3.5" />
          </Button>
          <Button
            size="sm"
            variant={appliedAll() ? "destructive" : "primary"}
            disabled={
              !fixedMode() ||
              !fixedStore.allUnified ||
              fixedStore.applying ||
              !unifiedFixedId() ||
              (!appliedAll() && !!unifiedFixedTheme()?.needsDownload)
            }
            onClick={() =>
              void (appliedAll()
                ? stopScope("all")
                : applyScope("all", unifiedFixedId()))
            }
          >
            <Show
              when={appliedAll()}
              fallback={<ArrowRight class="size-3.5" />}
            >
              <Square class="size-3 fill-current" />
            </Show>
            {appliedAll() ? t("displays.stopAll") : t("displays.applyAll")}
          </Button>
        </div>
      </section>

      <div
        class={clsx("mb-3 flex items-baseline justify-between", {
          hidden: catalogStore.status === "error",
        })}
      >
        <h2 class="text-body-sm font-semibold">{t("displays.individual")}</h2>
        <span class="font-mono text-caption text-muted-foreground">
          {plural("displays.monitorCount", monitors().length)}
        </span>
      </div>

      <Show
        when={monitors().length > 0}
        fallback={
          <div
            class={clsx(
              "flex flex-col items-center justify-center gap-2 rounded-[16px] border border-dashed border-border-2 py-16 text-center",
              { hidden: catalogStore.status === "error" },
            )}
          >
            <MonitorOff class="size-8 text-muted-foreground/40" />
            <p class="font-display text-subhead font-semibold">
              {t("displays.noMonitors")}
            </p>
            <p class="max-w-[38ch] text-body-sm text-muted-foreground">
              {t("displays.noMonitorsDesc")}
            </p>
          </div>
        }
      >
        <div
          class={clsx("grid gap-3 min-[1100px]:grid-cols-2", {
            hidden: catalogStore.status === "error",
          })}
        >
          <For each={monitors()}>
            {(monitor) => {
              const fixedThemeId = createMemo(() =>
                liveThemeForMon(monitor.id),
              );
              const liveThemeId = createMemo(() =>
                liveRandom() ? todayThemeId() : fixedThemeId(),
              );
              const liveTheme = createMemo(() => {
                const id = liveThemeId();
                return id ? themeById(id) : undefined;
              });
              const fixedTheme = createMemo(() => {
                const id = fixedThemeId();
                return id ? themeById(id) : undefined;
              });
              const fixedApplied = createMemo(() => isApplied(monitor.id));
              const applied = createMemo(() =>
                liveRandom() ? !!todayThemeId() : fixedApplied(),
              );
              const configured = createMemo(() =>
                isConfiguredTheme(monitor.id),
              );
              return (
                <article class="overflow-hidden rounded-[16px] border border-border bg-card">
                  <div
                    class={clsx(
                      "relative aspect-[16/7] overflow-hidden bg-muted",
                      fixedStore.allUnified && "opacity-55",
                    )}
                  >
                    <ThemeThumbnail
                      themeId={liveThemeId() ?? ""}
                      fallback={
                        <div class="grid h-full w-full place-items-center bg-card">
                          <Monitor class="size-6 text-muted-foreground" />
                        </div>
                      }
                    />
                    <div class="pointer-events-none absolute inset-x-0 bottom-0 bg-linear-to-t from-black/75 to-transparent px-3 pb-2 pt-8">
                      <div class="font-display text-subtitle font-semibold text-white">
                        {monitor.name}
                      </div>
                    </div>
                  </div>

                  <div class="flex flex-wrap items-center gap-3 px-3.5 py-3">
                    <div class="min-w-0 flex-1">
                      <div class="font-mono text-caption text-muted-foreground">
                        {liveRandom()
                          ? t("workspace.today")
                          : t("displays.currentTheme")}
                      </div>
                      <div class="mt-0.5 truncate text-body font-medium">
                        {liveTheme()?.name ??
                          (randomPending()
                            ? t("common.loading")
                            : liveRandom()
                              ? t("workspace.noThemeYet")
                              : t("displays.noTheme"))}
                      </div>
                      <div
                        class={clsx(
                          "mt-1 font-mono text-caption",
                          applied()
                            ? "text-success-strong"
                            : "text-muted-foreground",
                        )}
                      >
                        {applied()
                          ? t("displays.applied")
                          : liveRandom()
                            ? t("displays.notApplied")
                            : configured()
                              ? t("workspace.readyOn", {
                                  name: monitor.name,
                                })
                              : t("displays.notApplied")}
                      </div>
                    </div>

                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={
                        !fixedMode() ||
                        fixedStore.allUnified ||
                        fixedStore.applying
                      }
                      onClick={() => choose(monitor.id)}
                    >
                      {t("displays.chooseTheme")}
                    </Button>

                    <Show when={!fixedStore.allUnified && !liveRandom()}>
                      <Switch
                        aria-label={monitor.name}
                        checked={fixedApplied()}
                        disabled={
                          !fixedMode() ||
                          fixedStore.applying ||
                          !fixedThemeId() ||
                          (!fixedApplied() && !!fixedTheme()?.needsDownload)
                        }
                        onCheckedChange={(checked) =>
                          void (checked
                            ? applyScope(monitor.id, fixedThemeId())
                            : stopScope(monitor.id))
                        }
                      />
                    </Show>
                  </div>
                </article>
              );
            }}
          </For>
        </div>
      </Show>

      <Show when={catalogStore.status === "loading"}>
        <p class="mt-6 text-center text-body-sm text-muted-foreground">
          {t("common.loading")}
        </p>
      </Show>
    </div>
  );
}
