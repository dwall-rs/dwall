import { merge, omit } from "solid-js";
import type { TabsProps } from "./Tabs.types";
import { clsx } from "~/utils";
import { TabsProvider } from "./Tabs.context";

export const Tabs = (props: TabsProps) => {
  const merged = merge(
    {
      orientation: "horizontal",
      loop: true,
      dir: "ltr",
    } as const,
    props,
  );
  const others = omit(
    merged,
    "defaultValue",
    "value",
    "onValueChange",
    "orientation",
    "loop",
    "dir",
    "class",
    "children",
  );

  const isVertical = () => merged.orientation === "vertical";

  return (
    <div
      data-slot="tabs"
      data-orientation={merged.orientation}
      data-vertical={isVertical() ? "" : null}
      data-horizontal={isVertical() ? null : ""}
      dir={merged.dir}
      class={clsx(
        "group/tabs flex gap-2 data-[orientation=horizontal]:flex-col",
        merged.class,
      )}
      {...others}
    >
      <TabsProvider
        defaultValue={merged.defaultValue}
        value={merged.value}
        onValueChange={merged.onValueChange}
        orientation={merged.orientation}
        dir={merged.dir}
        loop={merged.loop}
      >
        {merged.children}
      </TabsProvider>
    </div>
  );
};
