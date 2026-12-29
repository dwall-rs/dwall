import { beforeEach, describe, expect, test, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  checkForUpdates: vi.fn(),
  relaunchApp: vi.fn(),
  toastInfo: vi.fn(),
  toastError: vi.fn(),
  hasPendingSettingsWork: vi.fn(() => false),
  promptRestart: vi.fn(),
  commitFocusedField: vi.fn(),
}));

vi.mock("@/ipc", () => ({
  checkForUpdates: mocks.checkForUpdates,
  relaunchApp: mocks.relaunchApp,
}));

vi.mock("@neut/ui/components/toast", () => ({
  toast: {
    info: mocks.toastInfo,
    error: mocks.toastError,
    success: vi.fn(),
  },
}));

vi.mock("@/i18n", () => ({
  t: (key: string, params?: Record<string, string>) =>
    params ? `${key}:${JSON.stringify(params)}` : key,
}));

vi.mock("./settings.store", () => ({
  settingsStore: { config: { network: { host: "127.0.0.1", port: 1086 } } },
}));

vi.mock("./ui.store", () => ({
  hasPendingSettingsWork: mocks.hasPendingSettingsWork,
  promptRestart: mocks.promptRestart,
  toggleView: vi.fn(),
  uiStore: { view: "settings" },
}));

vi.mock("@/lib/commit-focused-field", () => ({
  commitFocusedField: mocks.commitFocusedField,
}));

/** An update handle as the updater plugin hands it over. */
function updateHandle(version: string, body?: string) {
  return {
    version,
    body,
    close: vi.fn().mockResolvedValue(undefined),
    download: vi.fn().mockResolvedValue(undefined),
    install: vi.fn().mockResolvedValue(undefined),
  };
}

/** A fresh store, as a freshly opened window would see it. */
async function freshStore() {
  vi.resetModules();

  return await import("./update.store");
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.hasPendingSettingsWork.mockReturnValue(false);
});

describe("update store: checking on start-up", () => {
  test("an available update is announced once, with the version", async () => {
    mocks.checkForUpdates.mockResolvedValue(updateHandle("0.3.0"));

    const store = await freshStore();
    await store.checkOnStartup();
    await store.checkOnStartup();

    expect(store.updateStore.status).toBe("available");
    expect(store.updateStore.version).toBe("0.3.0");
    expect(mocks.checkForUpdates).toHaveBeenCalledTimes(1);
    expect(mocks.toastInfo).toHaveBeenCalledTimes(1);
    expect(mocks.toastInfo.mock.calls[0][0]).toContain("0.3.0");
    expect(mocks.toastInfo.mock.calls[0][1].action.label).toBeDefined();
  });

  test("the release notes the manifest carried reach the widget", async () => {
    mocks.checkForUpdates.mockResolvedValue(
      updateHandle("0.3.0", "### Added\n- changelog button"),
    );

    const store = await freshStore();
    await store.checkOnStartup();

    expect(store.updateStore.notes).toContain("changelog button");
  });

  /**
   * A check that finds nothing must not leave the previous version's notes in place: the
   * widget would show "what's new" for a release the user is already past.
   */
  test("a later check clears the notes", async () => {
    mocks.checkForUpdates.mockResolvedValueOnce(
      updateHandle("0.3.0", "old notes"),
    );
    mocks.checkForUpdates.mockResolvedValueOnce(null);

    const store = await freshStore();
    await store.check();
    expect(store.updateStore.notes).toBe("old notes");

    await store.check();
    expect(store.updateStore.notes).toBeNull();
  });

  test("an update without notes reports none", async () => {
    mocks.checkForUpdates.mockResolvedValue(updateHandle("0.3.0"));

    const store = await freshStore();
    await store.check();

    expect(store.updateStore.status).toBe("available");
    expect(store.updateStore.notes).toBeNull();
  });

  test("being up to date is not announced", async () => {
    mocks.checkForUpdates.mockResolvedValue(null);

    const store = await freshStore();
    await store.checkOnStartup();

    expect(store.updateStore.status).toBe("latest");
    expect(mocks.toastInfo).not.toHaveBeenCalled();
  });

  /**
   * The check runs without being asked for, on a machine that may be offline: the
   * widget has to look untouched afterwards, not like a failed action the user never
   * started.
   */
  test("a start-up failure is silent and leaves the widget untouched", async () => {
    mocks.checkForUpdates.mockRejectedValue(new Error("offline"));

    const store = await freshStore();
    await store.checkOnStartup();

    expect(store.updateStore.status).toBe("idle");
    expect(store.updateStore.error).toBeNull();
    expect(mocks.toastInfo).not.toHaveBeenCalled();
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  /** The check has to honour the proxy the user configured, so it waits for settings. */
  test("the check uses the configured network", async () => {
    mocks.checkForUpdates.mockResolvedValue(null);

    const store = await freshStore();
    await store.checkOnStartup();

    expect(mocks.checkForUpdates).toHaveBeenCalledWith({
      host: "127.0.0.1",
      port: 1086,
    });
  });
});

describe("update store: checking on request", () => {
  test("a manual check reports a failure in the widget", async () => {
    mocks.checkForUpdates.mockRejectedValue(new Error("offline"));

    const store = await freshStore();
    await store.check();

    expect(store.updateStore.status).toBe("error");
    expect(store.updateStore.error).toContain("offline");
    expect(mocks.toastInfo).not.toHaveBeenCalled();
  });

  test("a manual check that finds an update updates the widget without a toast", async () => {
    mocks.checkForUpdates.mockResolvedValue(updateHandle("0.3.0"));

    const store = await freshStore();
    await store.check();

    expect(store.updateStore.status).toBe("available");
    expect(mocks.toastInfo).not.toHaveBeenCalled();
  });

  /**
   * A manual check after the start-up one has already run still has to work: the
   * "once per window" rule belongs to the automatic check, not to the widget's button.
   */
  test("a manual check still runs after the start-up one", async () => {
    mocks.checkForUpdates.mockResolvedValue(null);

    const store = await freshStore();
    await store.checkOnStartup();
    await store.check();

    expect(mocks.checkForUpdates).toHaveBeenCalledTimes(2);
  });

  /** The handle of the previous check is released, so the Rust resource table shrinks. */
  test("checking again releases the previous update handle", async () => {
    const first = updateHandle("0.3.0");
    mocks.checkForUpdates.mockResolvedValueOnce(first);
    mocks.checkForUpdates.mockResolvedValueOnce(null);

    const store = await freshStore();
    await store.check();
    await store.check();

    expect(first.close).toHaveBeenCalledTimes(1);
  });
});

describe("update store: install and restart", () => {
  test("a successful install marks the update ready and relaunches", async () => {
    const handle = updateHandle("0.3.0");
    mocks.checkForUpdates.mockResolvedValue(handle);
    mocks.relaunchApp.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.check();
    await store.install();

    expect(handle.download).toHaveBeenCalledTimes(1);
    expect(handle.install).toHaveBeenCalledTimes(1);
    expect(store.updateStore.status).toBe("ready");
    expect(mocks.relaunchApp).toHaveBeenCalledTimes(1);
  });

  test("a failed relaunch leaves the installed update ready instead of failed", async () => {
    const handle = updateHandle("0.3.0");
    mocks.checkForUpdates.mockResolvedValue(handle);
    mocks.relaunchApp.mockRejectedValue(new Error("process busy"));

    const store = await freshStore();
    await store.check();
    await store.install();

    expect(store.updateStore.status).toBe("ready");
    expect(store.updateStore.error).toBeNull();
    expect(mocks.toastError).toHaveBeenCalledTimes(1);
  });

  test("a failed restart reports instead of rejecting", async () => {
    mocks.relaunchApp.mockRejectedValue(new Error("process busy"));

    const store = await freshStore();
    await expect(store.restart()).resolves.toBeUndefined();

    expect(mocks.toastError).toHaveBeenCalledTimes(1);
  });

  test("a download failure does not keep a token-bearing mirror URL", async () => {
    const handle = updateHandle("0.3.0");
    handle.download.mockRejectedValue(
      new Error(
        "error sending request for url (https://user:token@ghproxy.example/https://github.com/dwall-rs/dwall/releases/download/v1/setup.exe)",
      ),
    );
    mocks.checkForUpdates.mockResolvedValue(handle);

    const store = await freshStore();
    await store.check();
    await store.install();

    expect(store.updateStore.status).toBe("error");
    expect(store.updateStore.error).toContain(
      "error sending request for url (<url>)",
    );
    expect(store.updateStore.error).not.toContain("token");
    expect(store.updateStore.error).not.toContain("ghproxy.example");
    expect(store.updateStore.error).not.toContain("https://");
    expect(store.updateStore.installing).toBe(false);
  });

  test("an install failure does not keep a token-bearing mirror URL", async () => {
    const handle = updateHandle("0.3.0");
    handle.install.mockRejectedValue(
      new Error(
        "failed to install for url (https://user:token@ghproxy.example/setup.exe)",
      ),
    );
    mocks.checkForUpdates.mockResolvedValue(handle);

    const store = await freshStore();
    await store.check();
    await store.install();

    expect(store.updateStore.status).toBe("error");
    expect(store.updateStore.error).toContain(
      "failed to install for url (<url>)",
    );
    expect(store.updateStore.error).not.toContain("token");
    expect(store.updateStore.error).not.toContain("ghproxy.example");
    expect(store.updateStore.installing).toBe(false);
  });

  test("a downloaded update asks before installing when settings have unsaved work", async () => {
    const handle = updateHandle("0.3.0");
    mocks.checkForUpdates.mockResolvedValue(handle);
    mocks.hasPendingSettingsWork.mockReturnValue(true);

    const store = await freshStore();
    await store.check();
    await store.install();

    expect(store.updateStore.status).toBe("ready");
    expect(handle.download).toHaveBeenCalledTimes(1);
    // On Windows install() launches the installer and exits the app, so the guard must
    // run before it, not after a promise that never resolves.
    expect(handle.install).not.toHaveBeenCalled();
    expect(mocks.commitFocusedField).toHaveBeenCalledTimes(1);
    expect(mocks.commitFocusedField.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.hasPendingSettingsWork.mock.invocationCallOrder[0],
    );
    expect(mocks.promptRestart).toHaveBeenCalledTimes(1);
    expect(mocks.relaunchApp).not.toHaveBeenCalled();
  });

  test("after the leave choice the downloaded update installs and relaunches", async () => {
    const handle = updateHandle("0.3.0");
    mocks.checkForUpdates.mockResolvedValue(handle);
    mocks.hasPendingSettingsWork.mockReturnValue(true);
    mocks.relaunchApp.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.check();
    await store.install();
    expect(handle.install).not.toHaveBeenCalled();

    mocks.hasPendingSettingsWork.mockReturnValue(false);
    await store.completePendingUpdate();

    expect(handle.install).toHaveBeenCalledTimes(1);
    expect(mocks.relaunchApp).toHaveBeenCalledTimes(1);
    expect(mocks.promptRestart).toHaveBeenCalledTimes(1);
  });

  test("a restart request with unsaved settings opens the leave guard", async () => {
    mocks.hasPendingSettingsWork.mockReturnValue(true);

    const store = await freshStore();
    await store.restart();

    expect(mocks.commitFocusedField).toHaveBeenCalledTimes(1);
    expect(mocks.promptRestart).toHaveBeenCalledTimes(1);
    expect(mocks.relaunchApp).not.toHaveBeenCalled();
  });

  test("the relaunch after the leave choice bypasses the guard", async () => {
    mocks.hasPendingSettingsWork.mockReturnValue(true);
    mocks.relaunchApp.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.completePendingUpdate();

    expect(mocks.relaunchApp).toHaveBeenCalledTimes(1);
    expect(mocks.promptRestart).not.toHaveBeenCalled();
  });

  test("a second restart while the installer is launching does not install twice", async () => {
    let finishInstall!: () => void;
    const handle = updateHandle("0.3.0");
    handle.install.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishInstall = resolve;
        }),
    );
    mocks.checkForUpdates.mockResolvedValue(handle);
    mocks.relaunchApp.mockResolvedValue(undefined);

    const store = await freshStore();
    await store.check();
    const installing = store.install();
    await vi.waitFor(() => expect(handle.install).toHaveBeenCalledTimes(1));
    expect(store.updateStore.installing).toBe(true);

    await store.restart();
    await store.completePendingUpdate();
    expect(handle.install).toHaveBeenCalledTimes(1);

    finishInstall();
    await installing;
    expect(mocks.relaunchApp).toHaveBeenCalledTimes(1);
    expect(store.updateStore.installing).toBe(false);
  });
});
