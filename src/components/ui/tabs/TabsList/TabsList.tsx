import { merge, omit } from "solid-js";
import type { TabsListProps } from "./TabsList.types";
import { clsx } from "~/utils";
import { tabsListVariants } from "./TabsList.styles";
import { useTabsContext } from "../Tabs/Tabs.context";
import { useTabsKeyboard } from "../Tabs/useTabsKeyboard";
import { callEventHandler } from "~/utils";
import { TabsListContext } from "./TabsList.context";

export const TabsList = (props: TabsListProps) => {
  const merged = merge(
    { variant: "secondary", activateOnFocus: false } as const,
    props,
  );
  const others = omit(
    merged,
    "variant",
    "class",
    "activateOnFocus",
    "onKeyDown",
  );

  const ctx = useTabsContext();
  const { handleKeyDown } = useTabsKeyboard(ctx);

  return (
    <TabsListContext value={{ activateOnFocus: merged.activateOnFocus }}>
      <div
        role="tablist"
        data-slot="tabs-list"
        data-variant={merged.variant}
        aria-orientation={
          ctx.orientation() === "vertical" ? "vertical" : undefined
        }
        class={clsx(
          tabsListVariants({ variant: merged.variant }),
          merged.class,
        )}
        {...others}
        onKeyDown={(e) => {
          callEventHandler(merged.onKeyDown, e);
          if (!e.defaultPrevented) handleKeyDown(e);
        }}
      />
    </TabsListContext>
  );
};
