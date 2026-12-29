import { describe, expect, test } from "vitest";

import { redactUrls } from "./redact-urls";

describe("redactUrls", () => {
  test("a request error loses its URL and any credentials in it", () => {
    const message =
      "error sending request for url (https://user:token@ghproxy.example/https://github.com/dwall-rs/dwall/releases/download/v1/setup.exe)";

    expect(redactUrls(message)).toBe("error sending request for url (<url>)");
  });

  test("a message without a URL is unchanged", () => {
    expect(redactUrls("Disk full")).toBe("Disk full");
  });

  test("redaction does not stop inside a URL", () => {
    expect(
      redactUrls("request to https://[::1]/x?[REDACTED]=PRIVATE failed"),
    ).toBe("request to <url> failed");
    expect(redactUrls("https://mirror.example/x?token=PRIVATE")).toBe("<url>");
  });

  test("an unmatched parenthesis inside a URL does not end it", () => {
    const message =
      "error sending request for url (https://mirror.example/cache)segment/theme.zip?token=PRIVATE)";

    expect(redactUrls(message)).toBe("error sending request for url (<url>)");
  });

  test("punctuation around a URL survives", () => {
    expect(redactUrls("(https://example.com/x)")).toBe("(<url>)");
    expect(redactUrls("a (https://example.com/x/(y)) b")).toBe("a (<url>) b");
  });

  test("every URL is replaced and the text between them survives", () => {
    expect(
      redactUrls("a https://one.example/x b http://two.example/y) c"),
    ).toBe("a <url> b <url>) c");
  });
});
