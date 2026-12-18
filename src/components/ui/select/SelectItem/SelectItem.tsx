import { Show, omit } from "solid-js";
import { useSelectItem } from "./useSelectItem";
import type { SelectItemProps } from "./SelectItem.types";
import { clsx } from "~/utils";
import { Check } from "@lucide/solid";
import { createRefEffect } from "../ref-effect";

export function SelectItem(props: SelectItemProps) {
  const { isSelected, isActive, select, onMouseEnter } = useSelectItem(
    () => props,
  );

  const rest = omit(props, "value", "label", "disabled", "class", "children");

  const attachListeners = (el: HTMLDivElement) => {
    const handleClick = () => select();
    const handleMouseEnter = () => onMouseEnter();
    el.addEventListener("click", handleClick);
    el.addEventListener("mouseenter", handleMouseEnter);
    return () => {
      el.removeEventListener("click", handleClick);
      el.removeEventListener("mouseenter", handleMouseEnter);
    };
  };

  return (
    <div
      ref={createRefEffect(attachListeners)}
      role="option"
      tabindex={isSelected() ? 0 : -1}
      data-value={String(props.value)}
      aria-selected={isSelected() ? "true" : "false"}
      aria-disabled={
        props.disabled === undefined
          ? undefined
          : props.disabled
            ? "true"
            : "false"
      }
      class={clsx(
        "relative flex cursor-pointer select-none items-center rounded-sm py-1.5 pl-2 pr-6 text-sm outline-none",
        isActive() && "bg-neutral-100 dark:bg-neutral-800",
        props.disabled && "pointer-events-none opacity-50",
        props.class,
      )}
      {...rest}
    >
      {props.children ?? props.label ?? props.value}
      <span class="absolute right-2 flex h-3.5 w-3.5 items-center justify-center">
        <Show when={isSelected()}>
          <Check size={14} />
        </Show>
      </span>
    </div>
  );
}
