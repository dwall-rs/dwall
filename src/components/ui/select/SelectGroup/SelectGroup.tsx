import { omit } from "solid-js";
import type { SelectGroupProps } from "./SelectGroup.types";
import { clsx } from "~/utils";

export function SelectGroup(props: SelectGroupProps) {
  const others = omit(props, "class", "children");

  return (
    <li
      data-slot="select-group"
      role="group"
      class={clsx(props.class)}
      {...others}
    >
      {props.children}
    </li>
  );
}
