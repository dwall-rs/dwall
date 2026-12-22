// Responsibility: one settings row — label, explanation and control, divided from
// the next row by a rule rather than wrapped in its own card.
//       Note: do not destructure props (in Solid, destructuring loses reactivity, so language switches etc. cannot update).
import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { Check } from "@lucide/solid";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldTitle,
} from "@neut/ui/components/field";
import { clsx } from "@/utils";

interface Props {
  label: string;
  desc?: JSX.Element;
  okShow?: boolean;
  control: JSX.Element;
  stacked?: boolean;
}

export function SettingsRow(props: Props) {
  return (
    <Field
      orientation={props.stacked ? "vertical" : "horizontal"}
      class={clsx(
        "border-b border-border p-[15px_18px] transition-colors last:border-b-0 hover:bg-foreground/[0.015]",
        !props.stacked && "flex-wrap gap-y-3",
      )}
    >
      <FieldContent class="gap-1">
        <FieldTitle class="flex items-center gap-1.5 font-semibold">
          <span class="text-body">{props.label}</span>
          <Check
            class={clsx(
              "size-3.5 text-success transition-all duration-300",
              props.okShow ? "scale-100 opacity-100" : "scale-50 opacity-0",
            )}
          />
        </FieldTitle>
        <Show when={props.desc}>
          <FieldDescription class="max-w-[62ch] leading-relaxed">
            <span class="text-body-sm">{props.desc}</span>
          </FieldDescription>
        </Show>
      </FieldContent>
      <div class="shrink-0">{props.control}</div>
    </Field>
  );
}
