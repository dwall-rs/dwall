import { createUniqueId, onSettled, omit } from "solid-js";
import type { DialogDescriptionProps } from "./DialogDescription.types";
import { clsx } from "~/utils";
import { classes } from "./DialogDescription.styles";
import { useDialogContentContext } from "../DialogContent";

export const DialogDescription = (props: DialogDescriptionProps) => {
  const { setDescriptionID } = useDialogContentContext();

  const others = omit(props, "class");

  const id = createUniqueId();

  onSettled(() => {
    setDescriptionID(id);
  });

  return (
    <p
      id={id}
      data-slot="dialog-description"
      class={clsx(classes, props.class)}
      {...others}
    />
  );
};
