import type { ValidComponent } from "@solidjs/web";
import type { PolymorphicProps } from "~/types";

export type TooltipTriggerProps<T extends ValidComponent> = PolymorphicProps<T>;
