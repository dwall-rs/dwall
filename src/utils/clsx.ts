import type { JSX } from "@solidjs/web";
import { twMerge } from "tailwind-merge";

/** Flattens the class forms Solid 2 accepts (strings, nested arrays, condition objects). */
const flatten = (value: JSX.ClassValue, out: string[]): void => {
  if (value === null || value === undefined || value === false) return;
  if (typeof value === "string") {
    if (value) out.push(value);
    return;
  }
  if (typeof value === "number") {
    out.push(String(value));
    return;
  }
  if (Array.isArray(value)) {
    for (const entry of value) flatten(entry, out);
    return;
  }
  for (const [name, enabled] of Object.entries(value)) {
    if (enabled) out.push(name);
  }
};

export const clsx = (...classes: JSX.ClassValue[]): string => {
  const out: string[] = [];
  for (const value of classes) flatten(value, out);
  return twMerge(out);
};
