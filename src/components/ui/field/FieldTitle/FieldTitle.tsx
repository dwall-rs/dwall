import { omit } from "solid-js";
import { clsx } from "~/utils";
import type { FieldTitleProps } from "./FieldTitle.types";

export const FieldTitle = (props: FieldTitleProps) => {
  const others = omit(props, "class");

  return (
    <div
      data-slot="field-label"
      class={clsx(
        "flex w-fit items-center gap-2 text-sm font-medium group-data-[disabled=true]/field:opacity-50",
        props.class,
      )}
      {...others}
    />
  );
};
