import { Show, createMemo } from "solid-js";
import { clsx } from "~/utils";
import { toastVariants } from "./Toast.styles";
import type {
  ToastIcons,
  ToastProps,
  ToastT,
  ToastVariant,
} from "./Toast.types";
import { getAnimationClasses, getToastStyle } from "./Toast.utils";
import { ToastActions } from "./ToastActions";
import { ToastCloseButton, isCloseButtonVisible } from "./ToastCloseButton";
import { ToastContent } from "./ToastContent";
import { ToastIcon } from "./ToastIcon";
import { useToastLifecycle } from "./useToastLifecycle";

export function Toast(props: ToastProps) {
  const toast = () => props.toast;
  const toastType = createMemo(() => toast().type ?? "default");
  const richColors = createMemo(
    () => toast().richColors ?? props.defaultRichColors ?? false,
  );

  const variant = createMemo<ToastVariant>(
    () =>
      toast().variant ??
      props.variant ??
      (richColors() ? "semantic" : "popover"),
  );

  const { animationState, close, hold, release } = useToastLifecycle({
    toast,
    duration: () => props.duration,
    onRemove: (id) => props.onRemove(id),
  });

  let heldByPointer = false;
  let heldByFocus = false;
  const updateHold = () => {
    if (heldByPointer || heldByFocus) {
      hold();
    } else {
      release();
    }
  };

  const toastStyle = () =>
    getToastStyle({
      toast: toast(),
      index: props.index,
      total: props.total,
      expanded: props.expanded,
      position: props.position,
      gap: props.gap,
    });

  const animationClasses = () =>
    getAnimationClasses({
      index: props.index,
      expanded: props.expanded,
      position: props.position,
    });

  return (
    <li
      data-slot="toast"
      onPointerEnter={() => {
        heldByPointer = true;
        updateHold();
      }}
      onPointerLeave={() => {
        heldByPointer = false;
        updateHold();
      }}
      onFocusIn={() => {
        heldByFocus = true;
        updateHold();
      }}
      onFocusOut={(event) => {
        const next = event.relatedTarget;
        const element = event.currentTarget;
        if (next instanceof Node && element.contains(next)) return;

        heldByFocus = false;
        updateHold();
      }}
      data-type={toastType()}
      data-state={animationState()}
      data-variant={variant()}
      data-rich-colors={richColors()}
      data-testid={toast().testId}
      class={clsx(
        toastVariants({
          type: toastType(),
          variant: variant(),
        }),
        props.closeButton && "pr-8",
        animationClasses(),
        props.class,
        toast().class,
        toast().classes?.toast,
        toast().classes?.[toastType()],
      )}
      style={toastStyle()}
    >
      <Show
        when={toast().jsx}
        fallback={
          <ToastBody
            toast={toast()}
            icons={props.icons}
            closeButton={props.closeButton}
            closeButtonAriaLabel={props.closeButtonAriaLabel}
            onClose={close}
          />
        }
      >
        {toast().jsx}
      </Show>
    </li>
  );
}

function ToastBody(props: {
  toast: ToastT;
  icons?: ToastIcons;
  closeButton: boolean;
  closeButtonAriaLabel?: string;
  onClose: () => void;
}) {
  return (
    <>
      <ToastIcon toast={props.toast} icons={props.icons} />
      <ToastContent toast={props.toast} />
      <ToastActions toast={props.toast} onClose={props.onClose} />
      <Show when={isCloseButtonVisible(props.toast, props.closeButton)}>
        <ToastCloseButton
          ariaLabel={props.closeButtonAriaLabel}
          class={props.toast.classes?.closeButton}
          onClose={props.onClose}
        />
      </Show>
    </>
  );
}
