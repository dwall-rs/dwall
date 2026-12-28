import { createRoot } from "solid-js";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  currentSolarPosition: vi.fn(),
  settingsStore: {
    config: { position_source: { type: "MANUAL" } } as {
      position_source: { type: string };
    },
    saved: { position_source: { type: "AUTOMATIC" } } as {
      position_source: { type: string };
    },
  },
}));

vi.mock("@/ipc", () => ({
  currentSolarPosition: mocks.currentSolarPosition,
}));
vi.mock("@/store/settings.store", () => ({
  settingsStore: mocks.settingsStore,
}));

const source = { type: "AUTOMATIC" as const, cache_minutes: 15 };

async function freshLoader() {
  vi.resetModules();

  return await import("./useSolarPosition");
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(0));
  // Each test starts from the same draft/saved pair, so a test that changes the
  // saved source cannot leak into the next one.
  mocks.settingsStore.config = { position_source: { type: "MANUAL" } };
  mocks.settingsStore.saved = { position_source: { type: "AUTOMATIC" } };
  mocks.currentSolarPosition.mockReset();
  mocks.currentSolarPosition.mockImplementation(async () => ({
    altitude: 12,
    azimuth: 34,
  }));
});

afterEach(() => {
  vi.useRealTimers();
});

describe("solar position polling", () => {
  test("the live preview follows the saved source, not an unsaved draft", async () => {
    const { appliedPositionSource } = await freshLoader();

    expect(appliedPositionSource()).toEqual({ type: "AUTOMATIC" });

    const manual = { type: "MANUAL" };
    mocks.settingsStore.saved.position_source = manual;
    expect(appliedPositionSource()).toBe(manual);
    expect(appliedPositionSource()).not.toBe(
      mocks.settingsStore.config.position_source,
    );
  });

  test("the hook requests the position for the saved source", async () => {
    const { useSolarPosition } = await freshLoader();
    let reading: { altitude: number; azimuth: number } | undefined;
    let stop = () => {};

    await createRoot(async (dispose) => {
      stop = dispose;
      const { position } = useSolarPosition();
      // An async memo may hand back the value, the promise, or NotReadyError while
      // the read is in flight; keep reading until the mocked backend has settled.
      for (let attempt = 0; attempt < 50; attempt++) {
        try {
          reading = await position();
          break;
        } catch {
          await Promise.resolve();
        }
      }
    });
    stop();

    expect(mocks.currentSolarPosition).toHaveBeenCalledWith({
      type: "AUTOMATIC",
    });
    expect(reading).toEqual({ altitude: 12, azimuth: 34 });
  });

  test("simultaneous callers share one backend call", async () => {
    const { loadSolarPosition } = await freshLoader();

    const [a, b] = await Promise.all([
      loadSolarPosition(source),
      loadSolarPosition(source),
    ]);

    expect(a).toEqual(b);
    expect(mocks.currentSolarPosition).toHaveBeenCalledTimes(1);
  });

  test("a reading younger than the TTL is reused", async () => {
    const { loadSolarPosition } = await freshLoader();

    await loadSolarPosition(source);
    await loadSolarPosition(source);

    expect(mocks.currentSolarPosition).toHaveBeenCalledTimes(1);
  });

  test("the next poll after the TTL asks the backend again", async () => {
    const { loadSolarPosition } = await freshLoader();

    await loadSolarPosition(source);
    vi.advanceTimersByTime(30_001);
    await loadSolarPosition(source);

    expect(mocks.currentSolarPosition).toHaveBeenCalledTimes(2);
  });

  test("different position sources are not shared", async () => {
    const { loadSolarPosition } = await freshLoader();

    await loadSolarPosition(source);
    await loadSolarPosition({
      type: "MANUAL",
      latitude: 1,
      longitude: 2,
      altitude: 0,
    });

    expect(mocks.currentSolarPosition).toHaveBeenCalledTimes(2);
  });

  test("a failed read is retried instead of cached", async () => {
    const { loadSolarPosition } = await freshLoader();
    mocks.currentSolarPosition.mockRejectedValueOnce(new Error("denied"));

    await expect(loadSolarPosition(source)).rejects.toThrow("denied");
    await loadSolarPosition(source);

    expect(mocks.currentSolarPosition).toHaveBeenCalledTimes(2);
  });
});
