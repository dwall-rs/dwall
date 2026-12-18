import { Button } from "~/components/ui/button/Button";
import type { InputGroupButtonProps } from "./InputGroupButton.types";
import { createMemo, merge, omit } from "solid-js";
import { clsx } from "~/utils";
import { inputGroupButtonVariants } from "./InputGroupButton.styles";

export const InputGroupButton = (props: InputGroupButtonProps) => {
  const merged = merge(
    { type: "button", variant: "ghost", size: "xs" } as const,
    props,
  );
  const others = omit(merged, "size", "variant", "class");

  const iconOnly = createMemo(() => !!others.icon && !others.children);

  return (
    <Button
      {...others}
      data-size={merged.size}
      variant={merged.variant}
      class={clsx(
        inputGroupButtonVariants({
          size: iconOnly() ? undefined : merged.size,
          iconSize: iconOnly() ? merged.size : undefined,
        }),
        merged.class,
      )}
    />
  );
};
