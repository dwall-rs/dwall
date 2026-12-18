import { type Accessor, createEffect, createSignal, untrack } from "solid-js";

export const EXIT_FALLBACK_MS = 300;

export interface UsePresenceOptions {
  visible: Accessor<boolean>;

  element: Accessor<HTMLElement | undefined>;

  consumeSuppressExitAnimation: () => boolean;

  fallbackMs?: number;
}

export function usePresence(options: UsePresenceOptions): Accessor<boolean> {
  const fallbackMs = options.fallbackMs ?? EXIT_FALLBACK_MS;
  // Snapshot reads once: reading an accessor at the top of the hook would be an
  // untracked reactive read in the component body (Solid 2 dev warning).
  const [mounted, setMounted] = createSignal(untrack(() => options.visible()));
  let wasVisible = untrack(() => options.visible());

  createEffect(
    () => ({ visible: options.visible(), element: options.element() }),
    ({ visible, element }) => {
      const previous = wasVisible;
      wasVisible = visible;

      if (visible) {
        setMounted(true);
        return;
      }

      // First run, or the content element is not attached yet: unmount at once.
      if (!previous || !element) {
        setMounted(false);
        return;
      }

      if (options.consumeSuppressExitAnimation()) {
        setMounted(false);
        return;
      }

      const handleAnimationEnd = (event: AnimationEvent) => {
        if (event.target !== element) return;
        setMounted(false);
      };
      element.addEventListener("animationend", handleAnimationEnd);
      const fallback = window.setTimeout(() => setMounted(false), fallbackMs);

      // Returning the cleanup from the apply phase replaces the 1.x onCleanup calls:
      // it runs before the next run and on disposal.
      return () => {
        element.removeEventListener("animationend", handleAnimationEnd);
        window.clearTimeout(fallback);
      };
    },
  );

  return mounted;
}
