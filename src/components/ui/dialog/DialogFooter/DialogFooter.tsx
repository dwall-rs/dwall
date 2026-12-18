import { omit } from "solid-js";
import type { DialogFooterProps } from "./DialogFooter.types";
import { clsx } from "~/utils";
import { classes } from "./DialogFooter.styles";

export const DialogFooter = (props: DialogFooterProps) => {
  const others = omit(props, "class");

  return (
    <div
      data-slot="dialog-footer"
      class={clsx(classes, props.class)}
      {...others}
    />
  );
};
