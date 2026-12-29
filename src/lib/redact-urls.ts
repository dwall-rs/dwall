// Responsibility: keep URLs (and any token embedded in a mirror template) out of
// update error text shown to the user. Mirrors the Rust `redact_urls` in
// `crates/dwall-settings/src/error.rs` because installer download failures come from
// the updater plugin's JS call rather than through `DwallSettingsError`.

const URL_STOP = /[\s"'<>]/;

/** The length of the URL at the start of `text`, giving back a trailing closer. */
const redactedUrlLen = (text: string): number => {
  let end = text.length;

  while (end > 0) {
    const last = text[end - 1];
    const opener =
      last === ")" ? "(" : last === "]" ? "[" : last === "}" ? "{" : null;
    if (!opener) break;

    const prefix = text.slice(0, end);
    let opens = 0;
    let closes = 0;
    for (const character of prefix) {
      if (character === opener) opens++;
      else if (character === last) closes++;
    }
    if (closes <= opens) break;
    end -= 1;
  }

  return end;
};

/**
 * Replaces every http(s) URL in `text` with `<url>`.
 *
 * A URL ends at whitespace or a quote; closing brackets do not end it unless the
 * closing bracket has no opener left inside the candidate, which is the bracket
 * closing the surrounding message.
 */
export const redactUrls = (text: string): string => {
  let redacted = "";
  let rest = text;

  for (;;) {
    const http = rest.indexOf("http://");
    const https = rest.indexOf("https://");
    let start = -1;
    if (http >= 0 && https >= 0) start = Math.min(http, https);
    else if (http >= 0) start = http;
    else if (https >= 0) start = https;

    if (start < 0) return redacted + rest;

    redacted += rest.slice(0, start);
    const after = rest.slice(start);
    let candidateEnd = after.length;
    for (let i = 0; i < after.length; i++) {
      if (URL_STOP.test(after[i])) {
        candidateEnd = i;
        break;
      }
    }

    const urlEnd = redactedUrlLen(after.slice(0, candidateEnd));
    redacted += "<url>";
    rest = after.slice(urlEnd);
  }
};
