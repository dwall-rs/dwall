// Responsibility: today's random draw for read-only views — fetch the daemon's
// selection, validate its local date, and refresh for engine starts, pool saves, local
// midnight and window visibility.
import { type Accessor, createEffect, createSignal } from "solid-js";

import { getRandomSelection } from "@/ipc";
import {
  isRandomCandidate,
  isTodaySelection,
  localDateKey,
} from "@/models/random-mode";
import { availableThemeIds, themeList } from "@/store/catalog.selectors";
import { catalogStore } from "@/store/catalog.store";
import { engineStore } from "@/store/engine.store";
import { randomStore } from "@/store/random.store";
import { settingsStore } from "@/store/settings.store";

export interface RandomTodayState {
  /** Theme id of today's draw, or null while it is not known. */
  themeId: Accessor<string | null>;
  /** True while live random mode is still waiting for today's draw. */
  loading: Accessor<boolean>;
}

/**
 * Retry delays for the initial wait. Starting the engine spawns the daemon, which claims
 * its mutex before drawing and writing today's theme; the first read can therefore see
 * no draw or a stale file. Retry for about half a minute before settling to "no theme
 * drawn yet", then let the slow poll pick a later draw up.
 */
const RETRY_DELAYS_MS = [500, 1000, 2000, 4000, 8000, 16000];
/** Slow poll for the local-day change while the window stays open. */
const POLL_MS = 10 * 60_000;

/**
 * Reads today's random draw while live random mode is active in the background.
 *
 * The draw is only shown when the daemon is running random mode, its persisted date
 * matches the local date, and it is a candidate for the saved configuration: an explicit
 * saved pool must include it, and a theme the catalog lists as not installed is rejected
 * once the catalog is ready. The raw saved pool and current catalog are used rather than
 * the catalog-filtered editing snapshot, so an unloaded catalog or a daemon-available
 * legacy theme cannot reject a valid draw. After a pool save the saved pool rejects a
 * stale same-day file that the daemon is about to redraw; it and a missing draw stay in
 * the loading state while the hook retries. A theme that finishes downloading moves the
 * catalog's installed revision, so the draw is re-read immediately instead of waiting
 * for the slow poll. Once a missing draw has settled, later polls retry silently rather
 * than flipping the view back to loading for half a minute every ten minutes.
 */
export function useRandomToday(): RandomTodayState {
  const [themeId, setThemeId] = createSignal<string | null>(null);
  const [settled, setSettled] = createSignal(false);
  const live = () =>
    randomStore.applied && engineStore.checked && engineStore.running;
  const savedPool = (): string[] | null => {
    const mode = settingsStore.saved?.wallpaper_mode;
    return mode?.mode === "random" ? mode.pool : null;
  };

  createEffect(
    () => ({
      live: live(),
      savedAt: randomStore.savedAt,
      pool: savedPool(),
      catalogReady: catalogStore.status === "ready",
      installedRevision: catalogStore.installedRevision,
    }),
    (query) => {
      if (!query.live) {
        setThemeId(null);
        setSettled(false);
        return;
      }

      let disposed = false;
      let seq = 0;
      let attempt = 0;
      let retryTimer: ReturnType<typeof setTimeout> | undefined;
      let pollTimer: ReturnType<typeof setInterval> | undefined;
      let seenDate: string | null = null;
      let hasTheme = false;

      const clearRetry = () => {
        if (retryTimer !== undefined) {
          clearTimeout(retryTimer);
          retryTimer = undefined;
        }
      };

      const scheduleRetry = () => {
        if (disposed || retryTimer !== undefined) return;
        if (attempt >= RETRY_DELAYS_MS.length) {
          setSettled(true);
          return;
        }
        const delay = RETRY_DELAYS_MS[attempt++];
        retryTimer = setTimeout(() => {
          retryTimer = undefined;
          void load();
        }, delay);
      };

      const load = async () => {
        const current = ++seq;
        let selection = null;
        try {
          selection = await getRandomSelection();
        } catch {
          selection = null;
        }
        if (disposed || current !== seq) return;

        const today = localDateKey();
        if (
          isTodaySelection(selection, today) &&
          isRandomCandidate({
            themeId: selection.theme_id,
            pool: query.pool,
            catalogReady: query.catalogReady,
            knownIds: new Set(themeList().map((theme) => theme.id)),
            availableIds: new Set(availableThemeIds()),
          })
        ) {
          hasTheme = true;
          seenDate = today;
          setThemeId(selection.theme_id);
          setSettled(true);
          attempt = 0;
          clearRetry();
          return;
        }

        // A transient poll failure on the same day must not blank a draw we already have.
        if (hasTheme && seenDate === today) {
          setSettled(true);
          return;
        }

        // A new day or the first read: drop anything stale and wait for the daemon's draw.
        // If the view already settled to "no theme yet", keep that state while the poll
        // retries; only the first wait (or a day change) shows the loading state.
        const retrySilently = settled() && !hasTheme;
        hasTheme = false;
        seenDate = null;
        setThemeId(null);
        setSettled(retrySilently);
        scheduleRetry();
      };

      const reload = () => {
        if (disposed) return;
        attempt = 0;
        clearRetry();
        void load();
      };

      setThemeId(null);
      setSettled(false);
      void load();
      pollTimer = setInterval(reload, POLL_MS);

      const doc = globalThis.document;
      const onVisibility = () => {
        if (doc?.visibilityState === "visible") reload();
      };
      doc?.addEventListener("visibilitychange", onVisibility);

      return () => {
        disposed = true;
        seq += 1;
        clearRetry();
        if (pollTimer !== undefined) clearInterval(pollTimer);
        doc?.removeEventListener("visibilitychange", onVisibility);
      };
    },
  );

  return {
    themeId,
    loading: () => live() && themeId() === null && !settled(),
  };
}
