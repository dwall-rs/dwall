// Responsibility: fixed-mode stage — resolves the current scope's theme, the sun match
// and the frame list, then lays them out as image, frames, and control deck.
import {
  createEffect,
  createMemo,
  createSignal,
  Errored,
  Loading,
  refresh,
  Show,
} from "solid-js";
import { themeById } from "@/store/catalog.selectors";
import { catalogStore } from "@/store/catalog.store";
import type { Wallpaper } from "@/models/types";
import { getThemeWallpapers, matchWallpaper } from "@/ipc";
import { resourceValue } from "@/lib/resource";
import { t } from "@/i18n";
import {
  fixedStore,
  scopeKey,
  selectWallpaper,
  themeForMon,
} from "@/store/fixed.store";
import { useSolarPosition } from "@/hooks/useSolarPosition";
import { setView } from "@/store/ui.store";
import { monitorById } from "@/store/catalog.selectors";
import { PreviewPlate } from "./PreviewPlate";
import { SunPathPanel } from "./SunPathPanel";
import { ThemeDownload } from "./ThemeDownload";
import { ThemePanel } from "./ThemePanel";
import { WallpaperRail } from "./WallpaperRail";
import { StageError } from "./StageError";

export function FixedStage() {
  const themeId = createMemo(() => themeForMon(scopeKey()) ?? "");
  const theme = createMemo(() => themeById(themeId()));

  // The install revision is part of the key: a theme that has just finished downloading
  // has no frame list until the catalog says it is installed.
  const wallpapersKey = createMemo(() => ({
    id: themeId(),
    revision: catalogStore.installedRevision,
  }));

  const wallpapers = createMemo(async (): Promise<Wallpaper[]> => {
    const { id } = wallpapersKey();
    if (!id) return [];
    const angles = await getThemeWallpapers(id);
    return angles.map((a) => ({
      index: a.index,
      solar: { altitude: a.altitude, azimuth: a.azimuth },
    }));
  });

  const { position: current } = useSolarPosition({ pollMs: 60_000 });

  // The sun match trails the position reading and must not hold the stage: it re-runs
  // whenever a new reading lands, and the previous answer stays on screen meanwhile.
  // "pending" suppresses that stale answer for a newly selected theme.
  const [match, setMatch] = createSignal<{
    pending: boolean;
    entry: number | null;
  }>({ pending: false, entry: null });

  createEffect(
    () => {
      const cur = resourceValue(current);
      const id = themeId();
      return id && cur
        ? { id, altitude: cur.altitude, azimuth: cur.azimuth }
        : null;
    },
    (query) => {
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
  );

  const list = createMemo(() => wallpapers());
  const installed = createMemo(() => list().length > 0);

  // One image may correspond to several solar positions; the rail is deduplicated by image.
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

  // While the matcher is re-running for a newly selected theme, its previous answer
  // describes a different theme; do not mark that frame as matched.
  const matchedEntry = createMemo(() =>
    match().pending ? null : match().entry,
  );

  const matchedIndex = createMemo(() => {
    const entry = matchedEntry();
    return entry != null ? (list()[entry]?.index ?? null) : null;
  });

  const active = createMemo(() => {
    const items = list();
    if (fixedStore.selIndex != null) {
      return items.find((w) => w.index === fixedStore.selIndex) ?? null;
    }
    const entry = matchedEntry();
    return entry != null ? (items[entry] ?? null) : (items[0] ?? null);
  });

  const scopeName = () =>
    monitorById(scopeKey())?.name ?? t("workspace.allDisplays");

  // Before the catalog has answered there is no theme to judge: the empty fallback
  // theme must read as loading, not as an installed theme whose frames are missing.
  const catalogLoading = () =>
    catalogStore.status === "idle" || catalogStore.status === "loading";

  const retryWallpapers = (reset: () => void) => {
    refresh(wallpapers);
    reset();
  };

  return (
    <div class="grid items-start gap-5 min-[1024px]:grid-cols-[minmax(0,1fr)_320px] min-[1360px]:grid-cols-[minmax(0,1fr)_360px]">
      <div class="flex min-w-0 flex-col gap-4">
        <Errored
          fallback={(error, reset) => (
            <StageError
              message={String(error())}
              onRetry={() => retryWallpapers(reset)}
            />
          )}
        >
          <Loading
            fallback={
              <PreviewPlate
                themeId={themeId()}
                themeName={theme().name}
                scopeName={scopeName()}
                wallpapers={[]}
                wallpaper={null}
                matchedIndex={null}
                onSelect={selectWallpaper}
                loading
              />
            }
          >
            <PreviewPlate
              themeId={themeId()}
              themeName={theme().name}
              scopeName={scopeName()}
              wallpapers={unique()}
              wallpaper={active()}
              matchedIndex={matchedIndex()}
              onSelect={selectWallpaper}
              loading={catalogLoading()}
            />

            <Show when={theme().needsDownload && !installed()}>
              <div class="flex items-center justify-between gap-4 rounded-[14px] border border-border bg-card px-4 py-3">
                <div class="min-w-0">
                  <div class="text-body font-medium">
                    {t("stage.notInstalled")}
                  </div>
                  <div class="mt-0.5 font-mono text-label text-muted-foreground">
                    {theme().name}
                  </div>
                </div>
                <ThemeDownload themeId={themeId()} />
              </div>
            </Show>

            <Show when={installed()}>
              <WallpaperRail
                themeId={themeId()}
                wallpapers={unique()}
                matchedIndex={matchedIndex()}
                selIndex={fixedStore.selIndex}
                onSelect={selectWallpaper}
              />
            </Show>
          </Loading>
        </Errored>
      </div>

      <aside class="flex min-w-0 flex-col gap-4">
        {/* The deck keeps its layout while the frame list settles: a fallback panel with
            a loading status, instead of an empty 0 count that reads as "not installed". */}
        <Errored
          fallback={
            <ThemePanel
              theme={theme()}
              frameCount={0}
              loading
              onChangeTheme={() => setView("themes")}
            />
          }
        >
          <Loading
            fallback={
              <ThemePanel
                theme={theme()}
                frameCount={0}
                loading
                onChangeTheme={() => setView("themes")}
              />
            }
          >
            <ThemePanel
              theme={theme()}
              frameCount={unique().length}
              loading={catalogLoading()}
              onChangeTheme={() => setView("themes")}
            />
          </Loading>
        </Errored>

        {/* The aside repeats the stage's reads, so a backend failure that the stage
            already reports must not escape here as an unhandled error. */}
        <Errored fallback={null}>
          <Loading fallback={null}>
            <Show when={resourceValue(current)}>
              {(cur) => (
                <SunPathPanel
                  wallpapers={list()}
                  current={cur()}
                  matchedEntry={matchedEntry()}
                  selIndex={fixedStore.selIndex}
                  onSelect={selectWallpaper}
                />
              )}
            </Show>
          </Loading>
        </Errored>
      </aside>
    </div>
  );
}
