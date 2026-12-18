import { createContext, useContext } from "solid-js";
import type { TooltipContextValue } from "./Tooltip.types";

// The default-less `createContext<T>()` form throws ContextNotFoundError on a missing
// provider, which would leave no way to raise this component-specific message; `null`
// marks "not provided" and keeps the error below authoritative.
export const TooltipContext = createContext<TooltipContextValue | null>(null);

export function useTooltipContext(component: string): TooltipContextValue {
  const ctx = useContext(TooltipContext);
  if (!ctx) {
    throw new Error(`<${component}> 必须渲染在 <Tooltip> 内部`);
  }
  return ctx;
}
