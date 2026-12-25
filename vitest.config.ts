import path from "node:path";
import { defineConfig } from "vitest/config";

const pathSrc = path.resolve(import.meta.dirname, "src");

// Vitest uses this file *instead of* `vite.config.ts` when it exists, so the path
// aliases are repeated here.
//
// The `browser` condition matters: vitest resolves Solid's packages through the SSR
// resolver even for `environment: "node"`, and Vite 8 only reads `ssr.resolve.conditions`
// there (the top-level `resolve.conditions` alone still handed back
// `solid-js/dist/server.dev.js` (or `server.js`) — a store that applies updates but is
// not reactive —
// and emitted SERVER_WRITE warnings). `src/store/reactivity.test.ts` fails if the client
// build ever stops being used again.
export default defineConfig({
  resolve: {
    alias: {
      "~/": `${pathSrc}/`,
      "@/": `${pathSrc}/`,
    },
    conditions: ["development", "browser"],
  },
  ssr: {
    resolve: {
      conditions: ["development", "browser"],
    },
  },
  test: {
    environment: "node",
    setupFiles: ["./src/test-setup.ts"],
  },
});
