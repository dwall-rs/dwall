import type { ValidComponent } from "@solidjs/web";
import type { PolymorphicProps } from "~/types";

export type DialogTriggerProps<T extends ValidComponent> = PolymorphicProps<T>;
