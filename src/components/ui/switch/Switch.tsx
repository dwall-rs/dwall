import { createMemo, createSignal, merge, omit, untrack } from "solid-js";
import type { SwitchProps } from "./Switch.types";
import { callEventHandler, clsx } from "~/utils";
import { classes } from "./Switch.styles";

export const Switch = (props: SwitchProps) => {
  const merged = merge({ size: "md" } as const, props);

  const others = omit(
    merged,
    "id",
    "checked",
    "defaultChecked",
    "onCheckedChange",
    "size",
    "disabled",
    "class",
    "onClick",
    "onKeyDown",
  );

  const [internalChecked, setInternalChecked] = createSignal(
    untrack(() => merged.defaultChecked ?? false),
  );

  const toggle = () => {
    if (merged.checked !== undefined) {
      setInternalChecked(merged.checked);
      merged.onCheckedChange?.(!merged.checked);
      return;
    }

    const newChecked = !internalChecked();
    setInternalChecked(newChecked);
    merged.onCheckedChange?.(newChecked);
  };

  const handleClick = (event: MouseEvent) => {
    callEventHandler(merged.onClick, event);
    if (merged.disabled) return;
    toggle();
  };

  const handleKeyDown = (event: KeyboardEvent) => {
    callEventHandler(merged.onKeyDown, event);
    if (event.defaultPrevented || merged.disabled) return;
    if (event.key !== " " && event.key !== "Enter") return;

    event.preventDefault();
    if (event.repeat) return;
    toggle();
  };

  const checked = createMemo(() =>
    merged.checked !== undefined ? merged.checked : internalChecked(),
  );

  return (
    <span
      data-slot="switch"
      data-size={merged.size}
      data-checked={checked() ? "true" : "false"}
      data-disabled={merged.disabled ? "true" : undefined}
      role="switch"
      tabindex={merged.disabled ? -1 : 0}
      aria-checked={checked() ? "true" : "false"}
      aria-disabled={merged.disabled ? "true" : undefined}
      class={clsx(classes.switch, merged.class)}
      onClick={handleClick}
      onKeyDown={handleKeyDown}
      {...others}
    >
      <span
        data-slot="switch-thumb"
        class={classes.thumb}
        data-checked={checked() ? "true" : "false"}
      />
      <input
        id={merged.id}
        tabindex={-1}
        aria-hidden="true"
        type="checkbox"
        checked={checked()}
        class="sr-only"
        disabled={merged.disabled}
      />
    </span>
  );
};
