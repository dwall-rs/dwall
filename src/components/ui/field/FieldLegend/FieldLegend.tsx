import { merge, omit } from "solid-js";
import { clsx } from "~/utils";
import type { FieldLegendProps } from "./FieldLegend.types";

export const FieldLegend = (props: FieldLegendProps) => {
  const merged = merge({ variant: "legend" } as const, props);

  const others = omit(merged, "variant", "class");

  return (
    <legend
      data-slot="field-legend"
      data-variant={merged.variant}
      class={clsx(
        "mb-1.5 font-medium data-[variant=label]:text-sm data-[variant=legend]:text-base",
        merged.class,
      )}
      {...others}
    />
  );
};
