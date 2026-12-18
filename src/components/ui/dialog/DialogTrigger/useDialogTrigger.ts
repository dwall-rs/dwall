import type { ValidComponent } from "@solidjs/web";
import { useDialogContext } from "../Dialog";
import type { DialogTriggerProps } from "./DialogTrigger.types";

export interface UseDialogTriggerResult {
  open: () => boolean;
  isDisabled: () => boolean;

  handleClick: () => void;
}

export function useDialogTrigger<T extends ValidComponent>(
  props: () => DialogTriggerProps<T>,
): UseDialogTriggerResult {
  const { open, setOpen } = useDialogContext();

  const isDisabled = () => !!props().disabled;

  const handleClick = () => {
    if (isDisabled()) return;
    if (open()) return;
    setOpen(true);
  };

  return { open, isDisabled, handleClick };
}
