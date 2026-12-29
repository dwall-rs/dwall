import { describe, expect, test } from "vitest";

import type { CatalogTheme } from "@/ipc";

import {
  duplicateThemeNames,
  themeById,
  themeDisplayLabel,
  themeList,
  themeMatchesQuery,
  themeNameIsShared,
} from "./themes";

const entry = (over: Partial<CatalogTheme>): CatalogTheme => ({
  id: "Big Sur",
  name: "Big Sur",
  source: "catalog",
  thumbnails: [],
  installed: false,
  ...over,
});

describe("themeList", () => {
  test("marks a catalog theme whose frames are missing", () => {
    expect(themeList([entry({ installed: false })])[0].needsDownload).toBe(
      true,
    );
  });

  test("leaves an installed catalog theme alone", () => {
    expect(themeList([entry({ installed: true })])[0].needsDownload).toBe(
      false,
    );
  });

  test("never offers to download a custom theme, which is on disk already", () => {
    expect(
      themeList([entry({ source: "custom", installed: false })])[0]
        .needsDownload,
    ).toBe(false);
  });

  test("reuses the model while the entry's fields are unchanged", () => {
    // Row identity is what keeps <For> from remounting every tile (and refetching
    // every thumbnail) when the search box recomputes the list.
    const catalogEntry = entry({});

    expect(themeList([catalogEntry])[0]).toBe(themeList([catalogEntry])[0]);
  });

  test("rebuilds the model once the entry's installed flag flips", () => {
    const catalogEntry = entry({ installed: false });
    const before = themeList([catalogEntry])[0];
    expect(before.needsDownload).toBe(true);

    catalogEntry.installed = true;
    const after = themeList([catalogEntry])[0];

    expect(after.needsDownload).toBe(false);
    expect(after).not.toBe(before);
  });
});

describe("themeById", () => {
  test("takes the flag from the catalog entry", () => {
    expect(themeById([entry({})], "Big Sur").needsDownload).toBe(true);
  });

  test("does not invent a download for a theme outside the catalog", () => {
    expect(themeById([entry({})], "My Own Theme")).toEqual({
      id: "My Own Theme",
      name: "My Own Theme",
      needsDownload: false,
    });
  });

  test("falls back to the first catalog theme when no id is set", () => {
    const theme = themeById(
      [entry({ id: "Catalina", name: "Catalina" })],
      undefined,
    );
    expect(theme.id).toBe("Catalina");
  });
});

describe("duplicate theme names", () => {
  test("reports only names carried by more than one entry", () => {
    const entries = [
      entry({ id: "Big Sur", name: "Big Sur" }),
      entry({ id: "MyBigSur", name: "Big Sur", source: "custom" }),
      entry({ id: "Catalina", name: "Catalina" }),
    ];

    expect([...duplicateThemeNames(entries)]).toEqual(["Big Sur"]);
    expect(themeNameIsShared(entries, "MyBigSur")).toBe(true);
    expect(themeNameIsShared(entries, "Catalina")).toBe(false);
    expect(themeNameIsShared(entries, undefined)).toBe(false);
  });

  test("does not flag a name that only appears once", () => {
    const entries = [entry({ id: "Big Sur", name: "Big Sur" })];

    expect(themeNameIsShared(entries, "Big Sur")).toBe(false);
  });

  test("labels a shared name with its id, and leaves unique names alone", () => {
    const entries = [
      entry({ id: "Big Sur", name: "Big Sur" }),
      entry({ id: "MyBigSur", name: "Big Sur", source: "custom" }),
      entry({ id: "Catalina", name: "Catalina" }),
    ];

    expect(themeDisplayLabel(entries, entries[1])).toBe("Big Sur (MyBigSur)");
    // The built-in entry keeps its plain name: its id is already the name.
    expect(themeDisplayLabel(entries, entries[0])).toBe("Big Sur");
    expect(themeDisplayLabel(entries, entries[2])).toBe("Catalina");
    expect(themeDisplayLabel(entries, undefined)).toBe("");
    expect(themeDisplayLabel(entries, { id: "Missing", name: "Missing" })).toBe(
      "Missing",
    );
  });
});

describe("themeMatchesQuery", () => {
  const custom = { id: "MyBigSur", name: "Big Sur" };

  test("matches the display name and the id case-insensitively", () => {
    expect(themeMatchesQuery(custom, "big sur")).toBe(true);
    expect(themeMatchesQuery(custom, "BIG")).toBe(true);
    expect(themeMatchesQuery(custom, "mybigsur")).toBe(true);
    expect(themeMatchesQuery(custom, "Custom")).toBe(false);
  });

  test("an empty or whitespace-only query matches everything", () => {
    expect(themeMatchesQuery(custom, "")).toBe(true);
    expect(themeMatchesQuery(custom, "   ")).toBe(true);
  });
});
