// Responsibility: today's random draw for read-only views — fetch the daemon's
// selection, validate its local date, and refresh for engine starts, pool saves, local
// midnight and window visibility.
import { type Accessor, createEffect, createSignal } from "solid-js";

import { getRandomSelection } from "@/ipc";
import { isTodaySelection, localDateKey } from "@/models/random-mode";
import { catalogStore } from "@/store/catalog.store";
import { engineStore } from "@/store/engine.store";
import { randomStore } from "@/store/random.store";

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
 * matches the local date, and — once the catalog is ready — its theme is still in the
 * saved pool. The daemon restores a valid same-day draw on restart and redraws one that
 * left the pool, so a same-day file that is no longer a candidate is stale; it and a
 * missing draw stay in the loading state while the hook retries.
 */
export function useRandomToday(): RandomTodayState {
  const [themeId, setThemeId] = createSignal<string | null>(null);
  const [settled, setSettled] = createSignal(false);
  const live = () =>
    randomStore.applied && engineStore.checked && engineStore.running;

  createEffect(
    () => ({
      live: live(),
      savedAt: randomStore.savedAt,
      pool: [...randomStore.saved],
      catalogReady: catalogStore.status === "ready",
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
        // The saved pool is filtered by available themes, so before the catalog is ready
        // an empty list says nothing about whether the persisted draw is still valid.
        if (
          isTodaySelection(selection, today) &&
          (!query.catalogReady || query.pool.includes(selection.theme_id))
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
        hasTheme = false;
        seenDate = null;
        setThemeId(null);
        setSettled(false);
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
