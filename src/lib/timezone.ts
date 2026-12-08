// Responsibility: the webview's time zone, which decides where an update downloads from.

/** The zone whose machines download updates from the GitCode mirror. */
export const GITCODE_TIMEZONE = "Asia/Shanghai";

/**
 * The browser's zone, or null when the environment refuses to report one.
 *
 * The value travels to the Rust side, which makes the choice; the About section asks
 * the same question, so the release link and the download agree on the host.
 */
export function currentTimeZone(): string | null {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || null;
  } catch {
    return null;
  }
}

/**
 * Whether this machine is served by the GitCode mirror.
 *
 * Only the zone is known here: a SOCKS5 proxy or a mirror template outranks it, and
 * both live in the network settings, so the caller says whether one is configured.
 * Either setting exists to reach GitHub, and neither is bypassed for the mirror.
 */
export function usesGitcodeSource(
  timeZone: string | null,
  networkConfigured: boolean,
): boolean {
  if (networkConfigured) return false;
  return timeZone?.trim().toLowerCase() === GITCODE_TIMEZONE.toLowerCase();
}
