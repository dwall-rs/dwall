import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  getEngineStatus: vi.fn(),
  getDaemonLastError: vi.fn(),
  startEngine: vi.fn(),
  stopEngine: vi.fn(),
  syncStoppedSettings: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock("@/ipc", () => ({
  getEngineStatus: mocks.getEngineStatus,
  getDaemonLastError: mocks.getDaemonLastError,
  startEngine: mocks.startEngine,
  stopEngine: mocks.stopEngine,
}));

vi.mock("@neut/ui/components/toast", () => ({
  toast: { error: mocks.toastError, success: vi.fn(), info: vi.fn() },
}));

vi.mock("@/i18n", () => ({ t: (key: string) => key }));

vi.mock("./settings-refresh", () => ({
  syncStoppedSettings: mocks.syncStoppedSettings,
}));

/** A fresh store, as a fresh window would see it. */
async function freshStore() {
  vi.resetModules();

  return await import("./engine.store");
}

beforeEach(() => {
  vi.clearAllMocks();
});

describe("engine store: status refresh", () => {
  test("a running daemon reports the error line from its log", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue(
      "ERROR [dwall] Every configured monitor failed",
    );

    const store = await freshStore();
    await store.refresh();

    expect(store.engineStore.running).toBe(true);
    expect(store.engineStore.lastError).toContain(
      "Every configured monitor failed",
    );
  });

  test("a running daemon with a clean log reports no error", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue(null);

    const store = await freshStore();
    await store.refresh();

    expect(store.engineStore.lastError).toBeNull();
  });

  /// The daemon stops for good when the user's own location setting leaves it without
  /// a position, and the line it wrote is the only explanation the window can show.
  /// Dropping it on the first stopped poll left the status area saying only "engine not
  /// running" — with the two commands that could fix it unreachable from the UI.
  test("a stopped daemon keeps the reason it stopped", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue(
      "ERROR [dwall] Location access was denied for this app",
    );

    const store = await freshStore();
    await store.refresh();
    expect(store.engineStore.lastError).toContain("Location access");

    mocks.getEngineStatus.mockResolvedValue(false);
    await store.refresh();

    expect(store.engineStore.running).toBe(false);
    expect(
      store.engineStore.lastError,
      "the reason has to survive the daemon exiting",
    ).toContain("Location access");
    expect(
      mocks.getDaemonLastError,
      "the log is read once when it stops, not on every poll",
    ).toHaveBeenCalledTimes(2);

    // A daemon that has stopped writes nothing, so further polls must not re-read it.
    await store.refresh();
    expect(mocks.getDaemonLastError).toHaveBeenCalledTimes(2);
  });

  /// A window opened after the daemon already exited has never seen it running, so the
  /// transition alone would never trigger the read.
  test("a first poll onto a stopped daemon still reads its reason", async () => {
    mocks.getEngineStatus.mockResolvedValue(false);
    mocks.getDaemonLastError.mockResolvedValue(
      "ERROR [dwall] Location access was denied for this app",
    );

    const store = await freshStore();
    await store.refresh();

    expect(store.engineStore.running).toBe(false);
    expect(store.engineStore.lastError).toContain("Location access");
  });

  test("a failed log read is reported without hiding the status", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockRejectedValue(new Error("log locked"));

    const store = await freshStore();
    await store.refresh();

    expect(store.engineStore.running).toBe(true);
    expect(mocks.toastError).toHaveBeenCalledTimes(1);

    // The poll keeps running; one toast per failure streak, like the status query.
    await store.refresh();
    expect(mocks.toastError).toHaveBeenCalledTimes(1);
  });

  test("a recovered log read is reported again when it fails later", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockRejectedValueOnce(new Error("log locked"));

    const store = await freshStore();
    await store.refresh();
    expect(mocks.toastError).toHaveBeenCalledTimes(1);

    mocks.getDaemonLastError.mockResolvedValueOnce(null);
    await store.refresh();

    mocks.getDaemonLastError.mockRejectedValueOnce(
      new Error("log locked again"),
    );
    await store.refresh();
    expect(mocks.toastError).toHaveBeenCalledTimes(2);
  });

  test("a failed status query is surfaced instead of silently reporting stopped", async () => {
    mocks.getEngineStatus.mockRejectedValue(new Error("ipc down"));

    const store = await freshStore();
    await store.refresh();

    expect(mocks.toastError).toHaveBeenCalled();
    expect(store.engineStore.running).toBe(false);
    expect(
      store.engineStore.checked,
      "a failed query is unknown, not a confirmed stop",
    ).toBe(false);
  });

  test("an unchecked engine is not reported as stopped, and a later failure keeps the last state", async () => {
    mocks.getEngineStatus.mockRejectedValueOnce(new Error("ipc down"));

    const store = await freshStore();
    expect(store.engineStore.checked).toBe(false);

    await store.refresh();
    expect(store.engineStore.checked).toBe(false);
    expect(store.engineStore.running).toBe(false);

    mocks.getEngineStatus.mockResolvedValueOnce(true);
    await store.refresh();
    expect(store.engineStore.checked).toBe(true);
    expect(store.engineStore.running).toBe(true);

    mocks.getEngineStatus.mockRejectedValueOnce(new Error("ipc down again"));
    await store.refresh();
    expect(store.engineStore.checked).toBe(true);
    expect(store.engineStore.running).toBe(true);
  });
});

describe("engine store: start and stop", () => {
  test("starting the engine marks it running", async () => {
    mocks.startEngine.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.start();

    expect(mocks.startEngine).toHaveBeenCalledTimes(1);
    expect(store.engineStore.running).toBe(true);
  });

  test("stopping clears the error and mirrors the cleared mode", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue("ERROR [dwall] boom");
    mocks.stopEngine.mockResolvedValue(true);

    const store = await freshStore();
    await store.refresh();
    expect(store.engineStore.lastError).not.toBeNull();

    await store.stop();

    expect(mocks.stopEngine).toHaveBeenCalledTimes(1);
    expect(
      mocks.syncStoppedSettings,
      "a stop mirrors only the cleared mode instead of reloading the whole file",
    ).toHaveBeenCalledTimes(1);
    expect(store.engineStore.running).toBe(false);
    expect(store.engineStore.lastError).toBeNull();
  });

  /**
   * The queued stop runs after the writes before it. During that wait a poll can see
   * the daemon gone (it crashed, or an apply was restarting it); the stop still has to
   * clear wallpaper_mode, otherwise the next window open starts the daemon again.
   */
  test("a queued stop still clears the configuration after the daemon exits while waiting", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue(null);
    mocks.stopEngine.mockResolvedValue(false);

    const store = await freshStore();
    await store.refresh();
    const { queueConfigWrite } = await import("./config-write-queue");

    let releaseBlocker!: () => void;
    const blocker = queueConfigWrite(
      () =>
        new Promise<void>((resolve) => {
          releaseBlocker = resolve;
        }),
    );

    const stopping = store.stop();
    expect(mocks.stopEngine).not.toHaveBeenCalled();

    // The poll runs while the stop is still waiting and sees no daemon.
    mocks.getEngineStatus.mockResolvedValue(false);
    await store.refresh();
    expect(store.engineStore.running).toBe(false);

    releaseBlocker();
    await blocker;
    await stopping;

    expect(
      mocks.stopEngine,
      "clearing the configuration is independent of the cached running flag",
    ).toHaveBeenCalledTimes(1);
    expect(mocks.syncStoppedSettings).toHaveBeenCalledTimes(1);
  });

  test("a failed stop leaves the engine running and reports the failure", async () => {
    mocks.getEngineStatus.mockResolvedValue(true);
    mocks.getDaemonLastError.mockResolvedValue(null);
    mocks.stopEngine.mockRejectedValue(new Error("access denied"));

    const store = await freshStore();
    await store.refresh();
    await store.stop();

    expect(store.engineStore.running).toBe(true);
    expect(mocks.toastError).toHaveBeenCalled();
  });
});

describe("engine store: poll hygiene", () => {
  test("a failure that keeps repeating is reported once, not on every tick", async () => {
    mocks.getEngineStatus.mockRejectedValue(new Error("ipc down"));

    const store = await freshStore();
    await store.refresh();
    await store.refresh();
    await store.refresh();

    expect(mocks.toastError).toHaveBeenCalledTimes(1);
  });

  test("an older refresh that resolves late does not overwrite a newer one", async () => {
    let resolveOlder!: (running: boolean) => void;
    mocks.getEngineStatus
      .mockImplementationOnce(
        () =>
          new Promise<boolean>((resolve) => {
            resolveOlder = resolve;
          }),
      )
      .mockResolvedValueOnce(false);

    const store = await freshStore();
    const older = store.refresh();
    const newer = store.refresh();
    await newer;
    expect(store.engineStore.running).toBe(false);

    resolveOlder(true);
    await older;

    expect(store.engineStore.running).toBe(false);
  });
});
