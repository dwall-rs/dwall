import { createContext, useContext } from "solid-js";
import type { TooltipProviderContextValue } from "./TooltipProvider.types";

// Optional context: `null` means "no provider", so a <Tooltip> outside a
// <TooltipProvider> keeps working with its built-in defaults.
export const TooltipProviderContext =
  createContext<TooltipProviderContextValue | null>(null);

export function useTooltipProviderContext():
  | TooltipProviderContextValue
  | undefined {
  return useContext(TooltipProviderContext) ?? undefined;
}
