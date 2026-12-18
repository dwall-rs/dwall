import { omit } from "solid-js";
import type { SkeletonProps } from "./Skeleton.types";
import { clsx } from "~/utils";

export const Skeleton = (props: SkeletonProps) => {
  const others = omit(props, "class");

  return (
    <div
      data-slot="skeleton"
      class={clsx("animate-pulse rounded-md bg-muted", props.class)}
      {...others}
    />
  );
};
