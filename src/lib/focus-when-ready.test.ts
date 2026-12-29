import { describe, expect, test } from "vitest";

import { focusWhenReady } from "./focus-when-ready";

/** A target that only starts accepting focus once `readyAt` has passed. */
const makeTarget = (readyAt: number, clock: { now: number }) => {
  let focusedAt: number | null = null;
  const target = {
    focus: () => {
      if (clock.now >= readyAt) focusedAt = clock.now;
    },
  } as unknown as HTMLElement;

  return {
    target,
    isFocused: () => focusedAt !== null,
    focusedAt: () => focusedAt,
  };
};

describe("focusWhenReady", () => {
  test("focuses as soon as the target can take focus", () => {
    const clock = { now: 0 };
    const { target, isFocused } = makeTarget(0, clock);
    const scheduled: Array<() => void> = [];

    focusWhenReady({
      find: () => target,
      isFocused,
      schedule: (callback) => scheduled.push(callback),
      now: () => clock.now,
    });

    expect(scheduled).toHaveLength(1);
    scheduled.shift()?.();
    expect(isFocused()).toBe(true);
    expect(scheduled).toHaveLength(0);
  });

  test("keeps retrying across more frames than a fixed frame count while inert", () => {
    const clock = { now: 0 };
    // The dialog exit ends at 200 ms: many frames later on a 144 Hz display.
    const { target, isFocused, focusedAt } = makeTarget(200, clock);
    const scheduled: Array<() => void> = [];

    focusWhenReady({
      find: () => target,
      isFocused,
      schedule: (callback) => scheduled.push(callback),
      now: () => clock.now,
    });

    let frames = 0;
    while (scheduled.length > 0 && frames < 100) {
      clock.now += 7; // ~144 Hz
      frames++;
      scheduled.shift()?.();
    }

    expect(focusedAt()).toBeGreaterThanOrEqual(200);
    expect(frames).toBeGreaterThan(9);
    expect(isFocused()).toBe(true);
  });

  test("stops at the deadline when the target never accepts focus", () => {
    const clock = { now: 0 };
    const target = {
      focus: () => {},
    } as unknown as HTMLElement;
    const scheduled: Array<() => void> = [];

    focusWhenReady({
      find: () => target,
      isFocused: () => false,
      schedule: (callback) => scheduled.push(callback),
      now: () => clock.now,
      timeoutMs: 500,
    });

    let frames = 0;
    while (scheduled.length > 0 && frames < 1000) {
      clock.now += 16;
      frames++;
      scheduled.shift()?.();
    }

    expect(clock.now).toBeGreaterThanOrEqual(500);
    expect(clock.now).toBeLessThan(520);
    expect(scheduled).toHaveLength(0);
  });
});
