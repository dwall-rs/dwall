import { omit } from "solid-js";
import { dynamic, type ValidComponent } from "@solidjs/web";

import { useDialogTrigger } from "./useDialogTrigger";
import type { DialogTriggerProps } from "./DialogTrigger.types";

import { Button } from "~/components/ui/button";
import { callEventHandler, mergeRefs } from "~/utils";

export const DialogTrigger = <
  T extends ValidComponent = typeof Button<"button">,
>(
  props: DialogTriggerProps<T>,
) => {
  const { open, isDisabled, handleClick } = useDialogTrigger(() => props);

  const Component = dynamic(
    () => (props.component as ValidComponent) ?? Button<"button">,
  );

  const others = omit(
    props as unknown as Record<string, unknown>,
    "component",
    "ref",
    "onClick",
  );

  return (
    <Component
      {...others}
      ref={mergeRefs(props.ref)}
      onClick={(event: MouseEvent) => {
        handleClick();
        callEventHandler(props.onClick, event);
      }}
      disabled={isDisabled()}
      data-slot="dialog-trigger"
      aria-haspopup="dialog"
      aria-expanded={open() ? "true" : "false"}
      data-state={open() ? "open" : "closed"}
    />
  );
};
