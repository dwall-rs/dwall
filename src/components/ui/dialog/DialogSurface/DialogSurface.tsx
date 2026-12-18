import { createEffect, createSignal, omit, Show } from "solid-js";
import type { DialogSurfaceProps } from "./DialogSurface.types";
import { DialogPortal } from "../DialogPortal";
import { DialogOverlay } from "../DialogOverlay";
import { DialogContentContext } from "../DialogContent/DialogContent.context";
import { useDialogContext } from "../Dialog";
import { callEventHandler } from "~/utils";
import { useDialogFocus } from "./useDialogFocus";

export function DialogSurface(props: DialogSurfaceProps) {
  const { show, open, setShow } = useDialogContext();

  const others = omit(
    props,
    "role",
    "dismissOnOverlayClick",
    "overlayClass",
    "class",
    "children",
    "onKeyDown",
  );

  const { handleKeyDown } = useDialogFocus(open);

  const [titleID, setTitleID] = createSignal<string>();
  const [descriptionID, setDescriptionID] = createSignal<string>();
  const contentContext = { setTitleID, setDescriptionID };
  let surfaceRef: HTMLElement | undefined;

  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      const frame = requestAnimationFrame(() => {
        surfaceRef?.focus({ preventScroll: true });
      });
      return () => cancelAnimationFrame(frame);
    },
  );

  return (
    <Show when={show()}>
      <DialogContentContext value={contentContext}>
        <DialogPortal>
          <div
            role="presentation"
            class="fixed inset-0 select-none"
            aria-hidden="true"
          />
          <DialogOverlay
            dismissOnOverlayClick={props.dismissOnOverlayClick}
            class={props.overlayClass}
          />
          <span data-type="inside" class="sr-only" aria-hidden="true" />
          {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: this surface is role="dialog"/"alertdialog", both of which support aria-modal, aria-labelledby and aria-describedby */}
          <div
            ref={(el) => {
              surfaceRef = el;
            }}
            role={props.role ?? "dialog"}
            aria-modal="true"
            tabindex={-1}
            data-dialog-surface=""
            data-open={open() ? "true" : "false"}
            class={props.class}
            aria-labelledby={titleID()}
            aria-describedby={descriptionID()}
            onKeyDown={(event) => {
              callEventHandler(props.onKeyDown, event);
              if (!event.defaultPrevented) handleKeyDown(event);
            }}
            onAnimationEnd={() => {
              if (open()) return;
              setShow(false);
            }}
            {...others}
          >
            {props.children}
          </div>
          <span data-type="inside" class="sr-only" aria-hidden="true" />
        </DialogPortal>
      </DialogContentContext>
    </Show>
  );
}
