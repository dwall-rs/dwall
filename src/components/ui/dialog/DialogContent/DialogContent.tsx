import { omit, Show } from "solid-js";
import type { DialogContentProps } from "./DialogContent.types";
import { clsx } from "~/utils";
import { classes } from "./DialogContent.styles";
import { DialogSurface } from "../DialogSurface";
import { DialogClose } from "../DialogClose";

export const DialogContent = (props: DialogContentProps) => {
  // `??` rather than a `merge` default: an explicit `undefined` from the caller must
  // still mean "show the close button", as it did when `mergeProps` skipped undefined.
  const showCloseButton = () => props.showCloseButton ?? true;

  const others = omit(props, "showCloseButton", "class", "children");

  return (
    <DialogSurface
      {...others}
      role="dialog"
      data-slot="dialog-content"
      class={clsx(classes, props.class)}
    >
      {props.children}
      <Show when={showCloseButton()}>
        <DialogClose />
      </Show>
    </DialogSurface>
  );
};
