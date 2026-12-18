import {
  createEffect,
  createMemo,
  createSignal,
  omit,
  untrack,
} from "solid-js";
import { useScrollLock } from "~/hooks/useScrollLock";
import type { DialogProps } from "./Dialog.types";
import { DialogContext } from "./Dialog.context";

export const Dialog = (props: DialogProps) => {
  const others = omit(
    props,
    "open",
    "defaultOpen",
    "onOpenChange",
    "lockScroll",
    "dismissOnEscape",
    "children",
  );

  // One-time snapshots: the animation state and the uncontrolled open state are
  // seeded from the props at mount and then owned by this component, so a later
  // prop change must not reset them.
  const [show, setShow] = createSignal(
    untrack(() => props.open ?? props.defaultOpen ?? false),
  );

  const [internalOpen, setInternalOpen] = createSignal(
    untrack(() => props.defaultOpen ?? false),
  );

  const open = createMemo(() =>
    props.open === undefined ? internalOpen() : props.open,
  );
  const lockScroll = createMemo(() => props.lockScroll ?? true);

  useScrollLock(() => open() && lockScroll(), {
    allowedSelector: "[data-dialog-surface]",
  });

  const setOpen = (next: boolean) => {
    if (props.open === undefined) {
      setInternalOpen(next);
    }
    props.onOpenChange?.(next);
  };

  createEffect(
    () => [open(), props.dismissOnEscape] as const,
    ([isOpen, dismissOnEscape]) => {
      if (!isOpen || dismissOnEscape === false) return;
      const handleKeyDown = (event: KeyboardEvent) => {
        if (event.key !== "Escape" || event.defaultPrevented) return;
        event.preventDefault();
        setOpen(false);
      };
      document.addEventListener("keydown", handleKeyDown);
      return () => document.removeEventListener("keydown", handleKeyDown);
    },
  );

  createEffect(
    () => open(),
    (isOpen) => {
      if (isOpen) {
        setShow(true);
      }
    },
  );

  return (
    <DialogContext
      value={{
        show,
        setShow,
        open,
        setOpen,
      }}
    >
      <div data-slot="dialog" {...others}>
        {props.children}
      </div>
    </DialogContext>
  );
};
