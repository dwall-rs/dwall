import { type Accessor, createEffect, createSignal, onSettled } from "solid-js";
import { createHoldableTimer } from "~/lib/holdable-timer";
import type { ToastT } from "./Toast.types";

export const TOAST_LIFETIME = 4000;

export const EXIT_ANIMATION_MS = 200;

export interface UseToastLifecycleOptions {
  toast: Accessor<ToastT>;

  duration: Accessor<number | undefined>;

  onRemove: (id: string) => void;
}

export interface ToastLifecycle {
  animationState: Accessor<"open" | "closed">;
  close: () => void;
  hold: () => void;
  release: () => void;
}

/** The committed facts one exit needs. They are read in an effect's compute
 *  phase, because the apply phase is untracked and reading the store there
 *  would only ever see the value the compute phase already saw. */
interface ToastSnapshot {
  toast: ToastT;
  id: string;
  deleted: boolean;
  onDismiss: ToastT["onDismiss"];
}

export function useToastLifecycle(
  options: UseToastLifecycleOptions,
): ToastLifecycle {
  const [animationState, setAnimationState] = createSignal<"open" | "closed">(
    "closed",
  );
  // Signal writes are staged until the flush, so `animationState()` cannot judge
  // "already closing": two closes in one tick would each dismiss and queue a
  // removal. This plain flag is written synchronously with the signal, so it can.
  let entered = false;

  onSettled(() => {
    const raf = requestAnimationFrame(() => {
      entered = true;
      setAnimationState("open");
    });
    return () => cancelAnimationFrame(raf);
  });

  const snapshotToast = (): ToastSnapshot => {
    const toast = options.toast();
    return {
      toast,
      id: toast.id,
      deleted: toast.delete === true,
      onDismiss: toast.onDismiss,
    };
  };

  const finishClose = (snapshot: ToastSnapshot) => {
    entered = false;
    setAnimationState("closed");
    snapshot.onDismiss?.(snapshot.toast);
    setTimeout(() => options.onRemove(snapshot.id), EXIT_ANIMATION_MS);
  };

  const close = () => {
    if (!entered) return;

    finishClose(snapshotToast());
  };

  // External dismiss (`toast.delete`): the compute phase reads the marker and the
  // entry state (a marker set before the toast entered must still close it), the
  // apply phase decides on the synchronous flag and runs the exit.
  createEffect(
    () => ({ ...snapshotToast(), state: animationState() }),
    (snapshot) => {
      if (snapshot.deleted && snapshot.state === "open" && entered) {
        finishClose(snapshot);
      }
    },
  );

  const autoClose = createHoldableTimer(() => {
    const current = options.toast();
    current.onAutoClose?.(current);
    close();
  });

  // Auto-close timer: the compute phase reads the delete marker, the type, the
  // duration and the Toaster-level fallback; the apply phase arms or stops the
  // holdable timer and returns its disposal. It deliberately does not read
  // `animationState`, otherwise entering the toast would restart the countdown.
  createEffect(
    () => {
      const current = options.toast();
      return {
        permanent:
          current.delete === true ||
          current.type === "loading" ||
          current.duration === Infinity ||
          current.duration === 0,
        duration: current.duration ?? options.duration() ?? TOAST_LIFETIME,
      };
    },
    ({ permanent, duration }) => {
      if (permanent) {
        autoClose.stop();
        return;
      }

      autoClose.start(duration);
      return autoClose.stop;
    },
  );

  return {
    animationState,
    close,
    hold: autoClose.hold,
    release: autoClose.release,
  };
}
