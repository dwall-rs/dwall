import { createEffect, createSignal } from "solid-js";

/**
 * A Solid 2 ref callback cannot register a cleanup: it runs in an unowned
 * scope, so element listeners are attached from an effect instead. The ref
 * only stores the element; the effect runs the setup and returns its cleanup
 * when the element goes away.
 */
export function createRefEffect<T extends Element = HTMLElement>(
  setup: (el: T) => () => void,
) {
  const [element, setElement] = createSignal<T | undefined>(undefined, {
    ownedWrite: true,
  });

  createEffect(
    () => element(),
    (el) => {
      if (!el) return;
      return setup(el);
    },
  );

  return (el: T) => {
    setElement(() => el);
  };
}
