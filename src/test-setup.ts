// The store tests run Solid's client build (see vitest.config.ts), so effects are real.
// The locale effect sets document.documentElement.lang and its data-lang attribute; node
// has no DOM, so give the effect the one element it touches. Tests that install their own
// globals still win; this shim is not registered with vi.stubGlobal, so unstubAllGlobals
// does not remove it.
if (typeof globalThis.document === "undefined") {
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: {
      documentElement: { lang: "", setAttribute: () => {} },
      getElementById: () => null,
    },
  });
}
