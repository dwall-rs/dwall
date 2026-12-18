// Responsibility: appearance intent (mode) + resolved appearance (resolved) + persistence.
//       "Auto follow system" = mode==='system'; no extra field is needed, avoiding cross-domain coupling with settings.
import type { ResolvedTheme, ThemeMode } from "@/models/types";
import { createStore } from "solid-js";

const STORAGE_KEY = "theme-mode";

function readStoredMode(): ThemeMode {
  if (typeof window === "undefined") return "system";

  try {
    const v = window.localStorage.getItem(STORAGE_KEY);
    return v === "light" || v === "dark" || v === "system" ? v : "system";
  } catch {
    // Storage can be unavailable — private mode, a blocked origin, an enterprise
    // policy — and throwing here would take down module evaluation and with it the
    // whole app. The system preference is a perfectly good fallback.
    return "system";
  }
}

function computeResolved(mode: ThemeMode): ResolvedTheme {
  if (mode !== "system") return mode;
  return typeof window !== "undefined" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
    ? "dark"
    : "light";
}

interface ThemeState {
  mode: ThemeMode;
  resolved: ResolvedTheme;
}

const storedMode = readStoredMode();
const [themeStore, setThemeStore] = createStore<ThemeState>({
  mode: storedMode,
  resolved: computeResolved(storedMode),
});

const setMode = (mode: ThemeMode) => {
  try {
    window.localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    /* ignore */
  }
  const resolved = computeResolved(mode);
  setThemeStore((state) => {
    state.mode = mode;
    state.resolved = resolved;
  });
};

/** Light ⇄ dark: invert the current resolved value, so one call flips to the opposite appearance even in system mode. */
const toggle = () => setMode(themeStore.resolved === "dark" ? "light" : "dark");

/** Written back by useThemeEngine when a system change is detected, for icons and others to read. */
const setResolved = (resolved: ResolvedTheme) =>
  setThemeStore((state) => {
    state.resolved = resolved;
  });

export { themeStore, setMode, toggle, setResolved };
