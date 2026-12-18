import { createUniqueId, omit, onSettled } from "solid-js";
import { clsx } from "~/utils";
import { useTabsContext } from "../Tabs/Tabs.context";
import { useTabsListContext } from "../TabsList/TabsList.context";
import { callEventHandler } from "~/utils";
import { tabsTriggerStyles } from "./TabsTrigger.styles";
import type { TabsTriggerProps } from "./TabsTrigger.types";

export const TabsTrigger = (props: TabsTriggerProps) => {
  const others = omit(
    props,
    "value",
    "class",
    "disabled",
    "onClick",
    "onFocus",
  );
  const ctx = useTabsContext();
  const listCtx = useTabsListContext();

  const id = createUniqueId();
  const triggerId = `tabs-trigger-${id}`;

  let elementRef: HTMLButtonElement | undefined;

  const disabled = () => !!props.disabled;
  const selected = () => ctx.isSelected(props.value);

  const tabIndex = () => {
    if (disabled()) return -1;
    const highlighted = ctx.highlightedValue();
    if (highlighted === props.value && ctx.isUsable(props.value)) return 0;
    if (
      (highlighted === undefined || !ctx.isUsable(highlighted)) &&
      ctx.isFirstEnabled(props.value)
    ) {
      return 0;
    }
    return -1;
  };

  onSettled(() => {
    ctx.setTriggerId(props.value, triggerId);
    return ctx.registerTrigger({
      value: props.value,
      disabled,
      element: elementRef!,
    });
  });

  return (
    <button
      type="button"
      ref={(el) => {
        elementRef = el;
      }}
      role="tab"
      id={triggerId}
      data-slot="tabs-trigger"
      data-active={selected() ? "" : null}
      data-highlighted={ctx.highlightedValue() === props.value ? "" : null}
      aria-selected={selected() ? "true" : "false"}
      aria-controls={ctx.getContentId(props.value)}
      aria-disabled={disabled() ? "true" : undefined}
      tabindex={tabIndex()}
      disabled={props.disabled}
      class={clsx(tabsTriggerStyles, props.class)}
      {...others}
      onClick={(e) => {
        if (!disabled()) ctx.setValue(props.value);
        callEventHandler(props.onClick, e);
      }}
      onFocus={(e) => {
        if (!disabled()) {
          ctx.setHighlightedValue(props.value);
          if (listCtx.activateOnFocus) ctx.setValue(props.value);
        }
        callEventHandler(props.onFocus, e);
      }}
    />
  );
};
