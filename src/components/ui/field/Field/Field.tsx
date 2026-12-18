import { merge, omit } from "solid-js";
import { clsx } from "~/utils";
import type { FieldProps } from "./Field.types";
import { fieldVariants } from "./Field.styles";

export const Field = (props: FieldProps) => {
  const merged = merge({ orientation: "vertical" } as const, props);

  const others = omit(merged, "orientation", "class");

  return (
    <div
      role="group"
      data-slot="field"
      data-orientation={merged.orientation}
      class={clsx(
        fieldVariants({ orientation: merged.orientation }),
        merged.class,
      )}
      {...others}
    />
  );
};
