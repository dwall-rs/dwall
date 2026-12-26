import { invoke } from "@tauri-apps/api/core";
import { Update } from "@tauri-apps/plugin-updater";

import { currentTimeZone } from "@/lib/timezone";
import type { Network, UpdateMetadata } from "./types";

export type { Update } from "@tauri-apps/plugin-updater";

/**
 * Checks for a newer release.
 *
 * The time zone travels with the call because the Rust side owns the choice of
 * download host: a mainland-China machine without a proxy or usable https
 * release-asset template downloads the installer from the GitCode mirror.
 */
export const checkForUpdates = async (network?: Network) => {
  const metadata = await invoke<UpdateMetadata | null>(
    "check_for_updates_cmd",
    {
      network,
      timezone: currentTimeZone(),
    },
  );
  return metadata
    ? new Update({ ...metadata, body: metadata.body ?? undefined, rawJson: {} })
    : null;
};

/**
 * The release-notes page for the host this machine's updates come from.
 *
 * The backend owns the host rule (time zone, SOCKS5 proxy, https release-asset
 * mirror template), so this URL can never disagree with the installer's source.
 */
export const getUpdateChangelogUrl = async (network?: Network) =>
  invoke<string>("update_changelog_url", {
    network,
    timezone: currentTimeZone(),
  });
