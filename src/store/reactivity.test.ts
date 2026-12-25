import {
  createEffect,
  createRoot,
  createSignal,
  createStore,
  flush,
} from "solid-js";
import { describe, expect, test } from "vitest";

/**
 * Guards the test environment itself: solid-js must resolve to its client build, not the
 * server build. The server build accepts writes but never notifies an effect, so every
 * store test would still pass while the app's reactive behaviour was untested.
 *
 * With the client build a write applies when the reactive queue flushes — on the next
 * microtask, or on an explicit `flush()`. Tests that assert in the same tick after a
 * store action call `flush()` first so they observe what the UI would.
 */
describe("Solid client reactivity under vitest", () => {
  test("a signal update re-runs an effect", () => {
    const seen: number[] = [];
    const [count, setCount] = createSignal(0);

    createRoot(() => {
      createEffect(
        () => count(),
        (value) => {
          seen.push(value);
        },
      );
    });
    flush();

    setCount(1);
    flush();
    setCount(2);
    flush();

    expect(seen).toEqual([0, 1, 2]);
  });

  test("a store write notifies an effect", () => {
    const seen: number[] = [];
    const [state, setState] = createStore({ count: 0 });

    createRoot(() => {
      createEffect(
        () => state.count,
        (value) => {
          seen.push(value);
        },
      );
    });
    flush();

    setState((draft) => {
      draft.count = 1;
    });
    flush();

    expect(seen).toEqual([0, 1]);
  });
});
