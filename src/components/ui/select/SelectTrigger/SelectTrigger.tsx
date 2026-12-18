import { omit } from "solid-js";
import { dynamic, type ValidComponent } from "@solidjs/web";
import { useSelectTrigger } from "./useSelectTrigger";
import type { SelectTriggerProps } from "./SelectTrigger.types";
import { clsx, mergeRefs } from "~/utils";
import { Button } from "~/components/ui/button";
import { ChevronDown } from "@lucide/solid";
import { createRefEffect } from "../ref-effect";

export const SelectTrigger = <
  T extends ValidComponent = typeof Button<"button">,
>(
  props: SelectTriggerProps<T>,
) => {
  const { ctx, isDisabled, attachListeners } = useSelectTrigger(() => props);
  const attachRef = createRefEffect(attachListeners);

  const Component = dynamic(
    () => (props.component as ValidComponent) ?? Button<"button">,
  );

  const others = omit(
    props as unknown as Record<string, unknown>,
    "component",
    "ref",
  );

  return (
    <Component
      {...others}
      disabled={isDisabled()}
      icon={<ChevronDown />}
      iconPosition="right"
      variant={props.variant ?? "outline"}
      ref={mergeRefs(ctx.setReference, props.ref, attachRef)}
      role="combobox"
      aria-haspopup="listbox"
      aria-expanded={ctx.open()}
      aria-controls={ctx.open() ? ctx.contentId : undefined}
      data-state={ctx.open() ? "open" : "closed"}
      data-disabled={isDisabled() ? "" : undefined}
      class={clsx("justify-between", props.class)}
    />
  );
};
