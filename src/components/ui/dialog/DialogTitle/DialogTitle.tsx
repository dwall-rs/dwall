import { createUniqueId, onSettled, omit } from "solid-js";
import type { DialogTitleProps } from "./DialogTitle.types";
import { clsx } from "~/utils";
import { classes } from "./DialogTitle.styles";
import { useDialogContentContext } from "../DialogContent";

export const DialogTitle = (props: DialogTitleProps) => {
  const { setTitleID } = useDialogContentContext();

  const others = omit(props, "class");

  const id = createUniqueId();

  onSettled(() => {
    setTitleID(id);
  });

  return (
    <h2
      id={id}
      data-slot="dialog-title"
      class={clsx(classes, props.class)}
      {...others}
    />
  );
};
