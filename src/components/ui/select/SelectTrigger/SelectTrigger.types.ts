import type { ValidComponent } from "@solidjs/web";
import type { PolymorphicProps } from "~/types";

export type SelectTriggerProps<T extends ValidComponent> = PolymorphicProps<T>;
