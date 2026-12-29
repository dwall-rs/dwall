import { describe, expect, test } from "vitest";

import { queueConfigWrite, waitForConfigWrites } from "./config-write-queue";

describe("config write queue", () => {
  test("runs writes in the order they were requested", async () => {
    const order: string[] = [];
    let releaseFirst!: () => void;

    const first = queueConfigWrite(
      () =>
        new Promise<void>((resolve) => {
          releaseFirst = () => {
            order.push("first");
            resolve();
          };
        }),
    );
    const second = queueConfigWrite(async () => {
      order.push("second");
    });

    releaseFirst();
    await Promise.all([first, second]);

    expect(order).toEqual(["first", "second"]);
  });

  test("a rejected write does not stall the writes behind it", async () => {
    const order: string[] = [];

    const failing = queueConfigWrite(async () => {
      order.push("failing");
      throw new Error("write refused");
    });
    const after = queueConfigWrite(async () => {
      order.push("after");
    });

    await expect(failing).rejects.toThrow("write refused");
    await after;

    expect(order).toEqual(["failing", "after"]);
  });

  test("waiting for the queue covers writes queued before and during the wait", async () => {
    let releaseFirst!: () => void;
    let releaseSecond!: () => void;
    let drained = false;

    const first = queueConfigWrite(
      () =>
        new Promise<void>((resolve) => {
          releaseFirst = resolve;
        }),
    );
    const waiting = waitForConfigWrites().then(() => {
      drained = true;
    });
    const second = queueConfigWrite(
      () =>
        new Promise<void>((resolve) => {
          releaseSecond = resolve;
        }),
    );

    releaseFirst();
    await first;
    await Promise.resolve();
    expect(drained).toBe(false);

    releaseSecond();
    await Promise.all([second, waiting]);
    expect(drained).toBe(true);
  });

  test("a failed write still lets the wait settle", async () => {
    const failing = queueConfigWrite(async () => {
      throw new Error("write refused");
    });

    await expect(waitForConfigWrites()).resolves.toBeUndefined();
    await expect(failing).rejects.toThrow("write refused");
  });
});
