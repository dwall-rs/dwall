// Responsibility: the webview's time zone, which the Rust side turns into an update
// download host; the rule itself lives only in dwall-settings.

/**
 * The browser's zone, or null when the environment refuses to report one.
 *
 * The value travels to the Rust side, which makes the choice for both the download
 * host and the release-notes link; the webview never decides it on its own.
 */
export function currentTimeZone(): string | null {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || null;
  } catch {
    return null;
  }
}
