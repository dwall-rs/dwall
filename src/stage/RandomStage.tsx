// Responsibility: random-mode stage — today's drawn theme, the sun match behind it, the
// pool it came from, and the save state of pool edits.
import {
  createEffect,
  createMemo,
  createSignal,
  Errored,
  For,
  Loading,
  onSettled,
  refresh,
  Show,
} from "solid-js";
import {
  isConfiguredPoolEmpty,
  randomInactiveReason,
  todayDrawThemeId,
} from "@/models/random-mode";
import type { Wallpaper } from "@/models/types";
import { getRandomSelection, getThemeWallpapers, matchWallpaper } from "@/ipc";
import { resourceValue } from "@/lib/resource";
import { t } from "@/i18n";
import { useSolarPosition } from "@/hooks/useSolarPosition";
import {
  availableThemes,
  themeById,
  themeLabel,
} from "@/store/catalog.selectors";
import { engineStore } from "@/store/engine.store";
import { randomStore } from "@/store/random.store";
import { settingsStore } from "@/store/settings.store";
import { setView } from "@/store/ui.store";
import { Button } from "@neut/ui/components/button";
import { clsx } from "@/utils";
import { ThemeThumbnail } from "@/scene/ThemeThumbnail";
import { PreviewPlate } from "./PreviewPlate";
import { StageError } from "./StageError";
import { SunPathPanel } from "./SunPathPanel";
import { RandomCommitRow } from "./RandomCommitRow";
import { CalendarDays, Images, Plus } from "@lucide/solid";

/** Shown while the daemon has not drawn a theme yet — and while the first draw is in flight. */
function NoThemeCard(props: { reason?: "inactive" | "stopped" | null }) {
  return (
    <div class="flex aspect-video w-full flex-col items-center justify-center gap-3 rounded-[18px] border border-dashed border-border-2 bg-card/50 text-center">
      <CalendarDays class="size-8 text-muted-foreground/50" />
      <div class="font-display text-card-title font-semibold">
        {t("workspace.noThemeYet")}
      </div>
      <p class="max-w-[42ch] px-4 text-body-sm leading-relaxed text-muted-foreground">
        {props.reason === "inactive"
          ? t("workspace.randomInactive")
          : props.reason === "stopped"
            ? t("workspace.randomStopped")
            : t("workspace.noThemeDesc")}
      </p>
      <Button size="sm" onClick={() => setView("themes")}>
        <Images class="size-3.5" />
        {t("workspace.editPool")}
      </Button>
    </div>
  );
}

export function RandomStage() {
  // The drawing and the frames of the theme it landed on are one answer: they are
  // fetched together so the stage never shows a theme with another theme's frames.
  const selection = createMemo(async () => {
    const selected = await getRandomSelection();
    // A persisted file left over from yesterday is not today's draw: until the daemon
    // writes today's selection, show the "no theme yet" state instead of yesterday's.
    const id = todayDrawThemeId(selected);
    const angles = id ? await getThemeWallpapers(id) : [];
    const wallpapers: Wallpaper[] = angles.map((a) => ({
      index: a.index,
      solar: { altitude: a.altitude, azimuth: a.azimuth },
    }));
    return { id, wallpapers };
  });

  const todayId = createMemo(() => selection()?.id);
  const theme = createMemo(() => {
    const id = todayId();
    return id ? themeById(id) : undefined;
  });
  const list = createMemo(() => selection()?.wallpapers ?? []);
  const [previewIndex, setPreviewIndex] = createSignal<number | null>(null);

  const { position: current } = useSolarPosition({ pollMs: 60_000 });

  // The sun match trails the position reading and must not hold the stage: it re-runs
  // whenever a new reading lands, and the previous answer stays on screen meanwhile.
  // "pending" suppresses that stale answer for a newly drawn theme.
  const [match, setMatch] = createSignal<{
    pending: boolean;
    entry: number | null;
  }>({ pending: false, entry: null });

  createEffect(
    () => {
      const cur = resourceValue(current);
      const id = todayId();
      return id && cur
        ? { id, altitude: cur.altitude, azimuth: cur.azimuth }
        : null;
    },
    {
      effect: (query) => {
        if (!query) {
          setMatch({ pending: false, entry: null });
          return;
        }
        let cancelled = false;
        setMatch((prev) => ({ pending: true, entry: prev.entry }));
        matchWallpaper(query.id, query.altitude, query.azimuth).then(
          (entry) => {
            if (!cancelled) setMatch({ pending: false, entry });
          },
          () => {
            if (!cancelled) setMatch({ pending: false, entry: null });
          },
        );
        return () => {
          cancelled = true;
        };
      },
      error: () => {
        setMatch({ pending: false, entry: null });
      },
    },
  );

  const unique = createMemo(() => {
    const seen = new Set<number>();
    const result: Wallpaper[] = [];
    for (const w of list()) {
      if (!seen.has(w.index)) {
        seen.add(w.index);
        result.push(w);
      }
    }
    return result;
  });

  // While the matcher is re-running for a newly drawn theme, its previous answer
  // describes a different theme; do not mark that frame as matched.
  const matchedEntry = createMemo(() =>
    match().pending ? null : match().entry,
  );

  const matchedIndex = createMemo(() => {
    const entry = matchedEntry();
    return entry != null ? (list()[entry]?.index ?? null) : null;
  });

  createEffect(() => todayId(), {
    effect: () => {
      setPreviewIndex(null);
    },
    error: () => {
      setPreviewIndex(null);
    },
  });

  // Saving a new pool can make the daemon draw a different theme; give the restart a
  // moment, then ask again instead of showing yesterday's card until the next reload.
  createEffect(
    () => randomStore.savedAt,
    (savedAt) => {
      if (!savedAt) return;
      const timer = setTimeout(() => refresh(selection), 1200);
      return () => clearTimeout(timer);
    },
  );

  // The daemon can draw a new theme when the local day changes while this window stays
  // open. Poll slowly, and refresh immediately when the user returns to the window.
  onSettled(() => {
    const reload = () => {
      if (document.visibilityState === "visible") refresh(selection);
    };
    const timer = setInterval(reload, 10 * 60_000);
    document.addEventListener("visibilitychange", reload);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", reload);
    };
  });

  const active = createMemo(() => {
    const items = list();
    if (previewIndex() != null) {
      return items.find((w) => w.index === previewIndex()) ?? null;
    }
    const entry = matchedEntry();
    return entry != null ? (items[entry] ?? null) : (items[0] ?? null);
  });

  // The pool card sits outside the stage's loading boundary, so it reads a settled
  // snapshot of today's theme instead of suspending on the drawing.
  const [todayName, setTodayName] = createSignal<string | null>(null);
  createEffect(() => (theme() ? themeLabel(theme()) : null), {
    effect: (name) => {
      setTodayName(name);
    },
    error: () => {
      setTodayName(null);
    },
  });

  const pool = createMemo(() =>
    randomStore.selected
      .map((id) => themeById(id))
      .filter((theme) => !theme.needsDownload),
  );
  const total = createMemo(() => availableThemes().length);

  const retrySelection = (reset: () => void) => {
    refresh(selection);
    reset();
  };
  // "Active" is the saved random mode plus a running engine. A stopped daemon still
  // has the mode in config.toml, so the mode alone is not enough to claim it is live;
  // an empty pool is only "choose a pool" when the saved config names one explicitly,
  // not when the catalog-filtered editing pool is empty because the catalog has not
  // loaded or does not list a theme the daemon can still apply.
  const inactiveReason = () =>
    randomInactiveReason({
      applied: randomStore.applied,
      poolIsEmpty: isConfiguredPoolEmpty(settingsStore.saved?.wallpaper_mode),
      engineChecked: engineStore.checked,
      engineRunning: engineStore.running,
    });

  return (
    <div class="grid items-start gap-5 min-[1024px]:grid-cols-[minmax(0,1fr)_320px] min-[1360px]:grid-cols-[minmax(0,1fr)_360px]">
      <Show when={inactiveReason()}>
        <div class="min-[1024px]:col-span-2 rounded-[12px] border border-warning/30 bg-warning-dim px-3.5 py-2.5 text-body-sm leading-relaxed text-warning-strong">
          {inactiveReason() === "stopped"
            ? t("workspace.randomStopped")
            : t("workspace.randomInactive")}
        </div>
      </Show>
      <div class="flex min-w-0 flex-col gap-4">
        <Errored
          fallback={(error, reset) => (
            <StageError
              message={String(error())}
              onRetry={() => retrySelection(reset)}
            />
          )}
        >
          <Loading fallback={<NoThemeCard reason={inactiveReason()} />}>
            <Show
              when={theme()}
              fallback={<NoThemeCard reason={inactiveReason()} />}
            >
              {(today) => (
                <PreviewPlate
                  themeId={today().id}
                  themeName={themeLabel(today())}
                  scopeName={t("workspace.today")}
                  wallpapers={unique()}
                  wallpaper={active()}
                  matchedIndex={matchedIndex()}
                  onSelect={setPreviewIndex}
                />
              )}
            </Show>
          </Loading>
        </Errored>

        <section class="min-w-0">
          <div class="mb-2.5 flex items-baseline justify-between gap-3">
            <h2 class="text-body-sm font-semibold text-foreground">
              {t("workspace.poolPreview")}
            </h2>
            <button
              type="button"
              onClick={() => setView("themes")}
              class="cursor-pointer text-label font-medium text-primary hover:underline"
            >
              {t("workspace.editPool")}
            </button>
          </div>

          <Show
            when={pool().length > 0}
            fallback={
              <button
                type="button"
                onClick={() => setView("themes")}
                class="flex w-full cursor-pointer items-center justify-center gap-2 rounded-[14px] border border-dashed border-border-2 px-4 py-8 text-body-sm text-muted-foreground transition-colors hover:border-primary/40 hover:text-foreground"
              >
                <Plus class="size-4" />
                {t("themes.addToPool")}
              </button>
            }
          >
            <div class="grid grid-cols-2 gap-2 min-[900px]:grid-cols-3 min-[1400px]:grid-cols-4">
              <For each={pool()}>
                {(item) => (
                  <div class="group relative aspect-video overflow-hidden rounded-[10px] border border-border">
                    <ThemeThumbnail
                      themeId={item.id}
                      class="transition-transform duration-300 group-hover:scale-[1.03]"
                    />
                    <div class="pointer-events-none absolute inset-x-0 bottom-0 bg-linear-to-t from-black/80 to-transparent px-2 pb-1.5 pt-5 text-label font-medium text-white">
                      {themeLabel(item)}
                    </div>
                  </div>
                )}
              </For>
            </div>
          </Show>
        </section>
      </div>

      <aside class="flex min-w-0 flex-col gap-4">
        <section class="rounded-[16px] border border-border bg-card p-4">
          <div class="flex items-center justify-between gap-2">
            <h2 class="text-label font-semibold text-muted-foreground">
              {t("workspace.pool")}
            </h2>
            <span class="rounded-full bg-accent px-2 py-0.5 font-mono text-caption text-accent-foreground">
              {t("workspace.daily")}
            </span>
          </div>

          <div class="mt-2 flex items-baseline gap-2">
            <span class="font-display text-hero font-semibold leading-none tracking-[-0.03em] text-warning-strong">
              {randomStore.selected.length}
            </span>
            <span class="font-mono text-label text-muted-foreground">
              / {total()}
            </span>
          </div>
          <p class="mt-1.5 text-label leading-relaxed text-muted-foreground">
            {t("themes.poolSubtitle")}
          </p>

          <div class="mt-3 flex items-center justify-between border-t border-border pt-3">
            <div class="min-w-0">
              <div class="font-mono text-caption text-muted-foreground">
                {t("workspace.today")}
              </div>
              <div class="mt-1 truncate text-body-sm font-medium">
                {todayName() ?? t("workspace.noThemeYet")}
              </div>
            </div>
            <span
              class={clsx(
                "ml-2 size-1.5 shrink-0 rounded-full",
                todayName() && randomStore.applied && engineStore.running
                  ? "bg-success"
                  : "bg-muted-foreground",
              )}
            />
          </div>

          <Show when={randomStore.selected.length === 0}>
            <p class="mt-2.5 text-label leading-relaxed text-warning-strong">
              {t("scope.randomEmpty")}
            </p>
          </Show>
        </section>

        {/* The aside repeats the stage's reads, so a backend failure that the stage
            already reports must not escape here as an unhandled error. */}
        <Errored fallback={null}>
          <Loading fallback={null}>
            <Show when={resourceValue(current)}>
              {(cur) => (
                <Show when={unique().length > 0}>
                  <SunPathPanel
                    wallpapers={list()}
                    current={cur()}
                    matchedEntry={matchedEntry()}
                    fullWidth
                  />
                </Show>
              )}
            </Show>
          </Loading>
        </Errored>

        <RandomCommitRow />
      </aside>
    </div>
  );
}
