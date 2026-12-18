import { merge, omit } from "solid-js";
import { clsx } from "~/utils";
import { classes } from "./Separator.styles";
import type { SeparatorProps } from "./Separator.types";

export const Separator = (props: SeparatorProps) => {
  const merged = merge({ orientation: "horizontal" } as const, props);
  const others = omit(merged, "orientation", "class");

  return (
    <div
      data-slot="separator"
      data-orientation={merged.orientation}
      data-horizontal={merged.orientation === "horizontal" ? "" : undefined}
      data-vertical={merged.orientation === "vertical" ? "" : undefined}
      class={clsx(classes, merged.class)}
      {...others}
    />
  );
};
