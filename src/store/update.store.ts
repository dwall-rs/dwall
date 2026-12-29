// Responsibility: app updates — state machine for check / download-install / relaunch; network config reuses settings.store.

import { createStore } from "solid-js";

import { toast } from "@neut/ui/components/toast";
import { t } from "@/i18n";
import { checkForUpdates, type Update, relaunchApp } from "@/ipc";
import { commitFocusedField } from "@/lib/commit-focused-field";
import { redactUrls } from "@/lib/redact-urls";
import { logger } from "@/utils";
import { settingsStore } from "./settings.store";
import {
  hasPendingSettingsWork,
  promptRestart,
  toggleView,
  uiStore,
} from "./ui.store";

const log = logger.child("update");

/** The element the start-up notification points at, set on the About group. */
const ABOUT_SECTION_ID = "settings-about";

export type UpdateStatus =
  | "idle"
  | "checking"
  | "latest"
  | "available"
  | "downloading"
  | "ready"
  | "error";

interface UpdateState {
  status: UpdateStatus;
  version: string | null;
  progress: number | null;
  error: string | null;
  /** True while the downloaded installer is being launched. */
  installing: boolean;
  /** Release notes of the offered version, when the manifest carried them. */
  notes: string | null;
}

const [updateStore, setUpdateStore] = createStore<UpdateState>({
  status: "idle",
  version: null,
  progress: null,
  error: null,
  installing: false,
  notes: null,
});

/** Handle of the update that can be installed right now; non-reactive — its derived fields are synced into the store. */
let pending: Update | null = null;
/** Whether `pending` has been downloaded and is ready for `install()`. */
let downloaded = false;
/** Synchronous re-entry guard: `install()` may never resolve on Windows. */
let installing = false;
let totalBytes = 0;
let receivedBytes = 0;

/**
 * Releases the resource registered on the Rust side by `check_for_updates_cmd`.
 * Every check adds one entry to the resource table, so without this the handle
 * count only ever grows.
 */
const releasePending = () => {
  if (!pending) return;

  void pending.close().catch((e) => {
    log.warn("Failed to release the update resource", e);
  });
  pending = null;
  downloaded = false;
  installing = false;
};

/**
 * Tells the user there is a new version and takes them to where it is installed.
 *
 * The About group is always mounted, so the action only has to bring it into view; the
 * install itself stays a deliberate click there rather than a button in a notification
 * that would download and relaunch the app on a mis-click.
 */
const announceUpdate = (version: string) => {
  toast.info(t("settings.about.updateToastTitle", { version }), {
    description: t("settings.about.updateToastHint"),
    action: {
      label: t("settings.about.updateToastAction"),
      onClick: () => {
        // The About group is mounted inside the settings view, which is hidden while
        // the user is on the stage; scrolling it into view without switching first
        // does nothing visible.
        if (uiStore.view !== "settings") toggleView();

        requestAnimationFrame(() => {
          globalThis.document
            ?.getElementById(ABOUT_SECTION_ID)
            ?.scrollIntoView({ behavior: "smooth", block: "center" });
        });
      },
    },
  });
};

/**
 * Runs the check.
 *
 * `automatic` marks the one the window starts by itself. Such a check stays quiet when
 * it fails — nobody asked for it, and an "update check failed" card on every start with
 * no network is noise — and says so through a notification when it succeeds. A manual
 * check leaves the failure in the widget, where the user is waiting for an answer.
 */
const runCheck = async (automatic: boolean) => {
  if (updateStore.status === "checking" || updateStore.status === "downloading")
    return;

  releasePending();

  setUpdateStore((state) => {
    state.status = "checking";
    state.version = null;
    state.progress = null;
    state.error = null;
    state.installing = false;
    state.notes = null;
  });

  try {
    const update = await checkForUpdates(
      settingsStore.config?.network ?? undefined,
    );
    if (!update) {
      setUpdateStore((state) => {
        state.status = "latest";
      });
      return;
    }

    pending = update;
    downloaded = false;
    setUpdateStore((state) => {
      state.status = "available";
      state.version = update.version;
      state.notes = update.body ?? null;
    });

    if (automatic) announceUpdate(update.version);
  } catch (e) {
    // The check goes through DwallSettingsError, which already redacts URLs; redact
    // again here so any future plugin-side error cannot leak a mirror token either.
    const message = redactUrls(String(e));
    log.error("Failed to check for updates", message);

    if (automatic) {
      // Back to the untouched state: the section shows its plain button again.
      setUpdateStore((state) => {
        state.status = "idle";
        state.error = null;
      });
      return;
    }

    setUpdateStore((state) => {
      state.status = "error";
      state.error = message;
    });
  }
};

/** Checks on the user's request. */
const check = () => runCheck(false);

/** Whether this window has already checked by itself. */
let startupChecked = false;

/**
 * Checks once when the settings window opens, and announces a new version.
 *
 * The app calls this after loading the settings, because the check has to honour the
 * configured proxy. It runs once per window: the root component remounts on hot reload
 * and could otherwise ask the same question repeatedly.
 */
const checkOnStartup = async () => {
  if (startupChecked) return;

  startupChecked = true;
  await runCheck(true);
};

const install = async () => {
  if (!pending || updateStore.status !== "available" || installing) return;

  totalBytes = 0;
  receivedBytes = 0;
  setUpdateStore((state) => {
    state.status = "downloading";
    state.progress = null;
    state.error = null;
    state.installing = false;
  });

  try {
    await pending.download((event) => {
      if (event.event === "Started") {
        totalBytes = event.data.contentLength ?? 0;
        const progress = totalBytes ? 0 : null;
        setUpdateStore((state) => {
          state.progress = progress;
        });
      } else if (event.event === "Progress") {
        receivedBytes += event.data.chunkLength;
        const progress = totalBytes
          ? Math.min(receivedBytes / totalBytes, 1)
          : null;
        setUpdateStore((state) => {
          state.progress = progress;
        });
      } else {
        setUpdateStore((state) => {
          state.progress = 1;
        });
      }
    });
  } catch (e) {
    failUpdate("Failed to download update", e);
    return;
  }

  // The download is complete, but installing is what launches the installer and, on
  // Windows, exits this app. Guard the install itself, not a relaunch that never runs.
  downloaded = true;
  setUpdateStore((state) => {
    state.status = "ready";
  });
  // Fields commit their draft on blur; flush a focused field before checking, or typed
  // text could look like a clean draft and be lost when the installer exits the app.
  commitFocusedField();
  if (hasPendingSettingsWork()) {
    promptRestart();
    return;
  }
  await launchInstaller();
};

/** Reports a download/install failure without exposing a token-bearing mirror URL. */
const failUpdate = (action: string, error: unknown) => {
  const message = redactUrls(String(error));
  log.error(action, message);
  releasePending();
  setUpdateStore((state) => {
    state.status = "error";
    state.error = message;
    state.installing = false;
  });
};

/**
 * Installs the already-downloaded update.
 *
 * On Windows `install()` launches the installer and exits this process, so the promise
 * may never resolve; if it does return, the update is installed and needs a relaunch.
 */
const launchInstaller = async () => {
  if (!pending || !downloaded || installing) return;

  // Set synchronously before awaiting: `install()` launches the installer and exits
  // the process on Windows, so its promise may never resolve. A second click on
  // Restart or a re-entrant completion must not launch the installer again.
  installing = true;
  setUpdateStore((state) => {
    state.installing = true;
  });

  try {
    await pending.install();
  } catch (e) {
    failUpdate("Failed to install update", e);
    return;
  }

  installing = false;
  downloaded = false;
  setUpdateStore((state) => {
    state.status = "ready";
    state.installing = false;
  });
  await relaunchAfterInstall();
};

/** Relaunches the app after an update, reporting a failure instead of rejecting. */
const relaunchAfterInstall = async () => {
  try {
    await relaunchApp();
  } catch (e) {
    log.error("Failed to relaunch after installing the update", e);
    toast.error(t("common.operationFailed"), { description: String(e) });
  }
};

/** Continues the update after the leave dialog's Save/Discard choice. */
const completePendingUpdate = async () => {
  if (installing) return;
  if (downloaded) await launchInstaller();
  else await relaunchAfterInstall();
};

const restart = async () => {
  if (installing) return;
  commitFocusedField();
  if (hasPendingSettingsWork()) {
    promptRestart();
    return;
  }
  await completePendingUpdate();
};

export {
  updateStore,
  check,
  checkOnStartup,
  install,
  restart,
  completePendingUpdate,
};
