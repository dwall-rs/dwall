import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { matchLocale, plural, setLocale } from "./index";

describe("matchLocale", () => {
  it("resolves a bare language tag to the dictionary that exists", () => {
    expect(matchLocale("en")).toBe("en-US");
    expect(matchLocale("en-GB")).toBe("en-US");
    expect(matchLocale("ja")).toBe("ja-JP");
    expect(matchLocale("ja-JP")).toBe("ja-JP");
    expect(matchLocale("ko")).toBe("ko-KR");
    expect(matchLocale("zh")).toBe("zh-CN");
  });

  it("keeps the Chinese variants apart", () => {
    expect(matchLocale("zh-CN")).toBe("zh-CN");
    expect(matchLocale("zh-Hans-CN")).toBe("zh-CN");
    expect(matchLocale("zh-TW")).toBe("zh-TW");
    expect(matchLocale("zh-Hant")).toBe("zh-TW");
    expect(matchLocale("zh-HK")).toBe("zh-HK");
    expect(matchLocale("zh-Hant-HK")).toBe("zh-HK");
    expect(matchLocale("zh-MO")).toBe("zh-HK");
  });

  it("has nothing to say about a language it does not carry", () => {
    expect(matchLocale("de-DE")).toBeUndefined();
    expect(matchLocale("fr")).toBeUndefined();
    expect(matchLocale("not a tag")).toBeUndefined();
  });
});

describe("plural count labels", () => {
  afterEach(() => {
    setLocale("en-US");
    flush();
  });

  it("English picks the one form only for a count of one", () => {
    setLocale("en-US");
    flush();

    expect(plural("themes.count", 1)).toBe("1 theme");
    expect(plural("themes.count", 2)).toBe("2 themes");
    expect(plural("themes.count", 0)).toBe("0 themes");

    expect(plural("workspace.frameCount", 1)).toBe("1 frame");
    expect(plural("workspace.frameCount", 2)).toBe("2 frames");
    expect(plural("workspace.frameCount", 0)).toBe("0 frames");

    expect(plural("displays.monitorCount", 1)).toBe("1 display");
    expect(plural("displays.monitorCount", 2)).toBe("2 displays");
    expect(plural("displays.monitorCount", 0)).toBe("0 displays");

    expect(plural("scope.randomDirty", 1, { excluded: 3 })).toBe(
      "Pool 1 theme · 3 excluded · unsaved",
    );
    expect(plural("scope.randomDirty", 2, { excluded: 3 })).toBe(
      "Pool 2 themes · 3 excluded · unsaved",
    );
    expect(plural("scope.randomDirty", 0, { excluded: 0 })).toBe(
      "Pool 0 themes · 0 excluded · unsaved",
    );
  });

  it("languages without plural inflection repeat the same text", () => {
    setLocale("zh-CN");
    flush();

    expect(plural("themes.count", 1)).toBe("1 套主题");
    expect(plural("themes.count", 2)).toBe("2 套主题");
    expect(plural("themes.count", 0)).toBe("0 套主题");
    expect(plural("workspace.frameCount", 1)).toBe("1 帧");
    expect(plural("workspace.frameCount", 2)).toBe("2 帧");
    expect(plural("displays.monitorCount", 1)).toBe("1 台显示器");
    expect(plural("displays.monitorCount", 2)).toBe("2 台显示器");
    expect(plural("scope.randomDirty", 1, { excluded: 3 })).toBe(
      "候选池 1 套 · 已排除 3 · 未保存",
    );
    expect(plural("scope.randomDirty", 2, { excluded: 3 })).toBe(
      "候选池 2 套 · 已排除 3 · 未保存",
    );
    expect(plural("scope.randomDirty", 0, { excluded: 0 })).toBe(
      "候选池 0 套 · 已排除 0 · 未保存",
    );
  });
});

describe("the saved locale", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  /** The module reads storage at evaluation time, so it has to be installed first. */
  const installStorage = (values: Record<string, string>) => {
    const entries = new Map(Object.entries(values));
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => entries.get(key) ?? null,
      setItem: (key: string, value: string) => entries.set(key, value),
      removeItem: (key: string) => entries.delete(key),
    });
  };

  it("ignores a stored value inherited from Object.prototype", async () => {
    installStorage({ "locale-choice": "1", locale: "toString" });

    const { locale } = await import("./index");

    expect(
      locale(),
      "a prototype property must not be treated as a language and crash the module",
    ).toBe("en-US");
  });

  it("still accepts a language the table really carries", async () => {
    installStorage({ "locale-choice": "1", locale: "ja-JP" });

    const { locale } = await import("./index");

    expect(locale()).toBe("ja-JP");
  });
});
