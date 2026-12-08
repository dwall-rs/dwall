import { invoke } from "@tauri-apps/api/core";
import { Update } from "@tauri-apps/plugin-updater";

import { currentTimeZone } from "@/lib/timezone";
import type { Network, UpdateMetadata } from "./types";

export type { Update } from "@tauri-apps/plugin-updater";

/**
 * Checks for a newer release.
 *
 * The time zone travels with the call because the Rust side owns the choice of
 * download host: a mainland-China machine without a proxy or mirror downloads the
 * installer from the GitCode mirror, and it has to be the same zone the About
 * section's release link uses.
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
