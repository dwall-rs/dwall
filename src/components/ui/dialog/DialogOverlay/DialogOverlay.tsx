import { omit } from "solid-js";
import type { DialogOverlayProps } from "./DialogOverlay.types";
import { clsx } from "~/utils";
import { classes } from "./DialogOverlay.styles";
import { useDialogContext } from "../Dialog";

export const DialogOverlay = (props: DialogOverlayProps) => {
  // Solid 2's `merge` treats an explicit `undefined` as an override, while the
  // Solid 1 `mergeProps` it replaced skipped it. `DialogSurface` always forwards this
  // prop (often undefined), so the default has to be applied with `??` here.
  const dismissOnOverlayClick = () => props.dismissOnOverlayClick ?? true;

  const others = omit(props, "class", "dismissOnOverlayClick", "onClick");

  const { open, setShow, setOpen } = useDialogContext();

  return (
    <div
      data-slot="dialog-overlay"
      role="presentation"
      aria-hidden="true"
      data-open={open() ? "true" : "false"}
      class={clsx(classes, props.class)}
      onClick={(
        event: MouseEvent & {
          currentTarget: HTMLDivElement;
          target: Element;
        },
      ) => {
        const userOnClick = props.onClick as
          | ((e: typeof event) => void)
          | undefined;
        userOnClick?.(event);
        if (dismissOnOverlayClick()) setOpen(false);
      }}
      onAnimationEnd={() => {
        if (open()) return;
        setShow(false);
      }}
      {...others}
    />
  );
};
