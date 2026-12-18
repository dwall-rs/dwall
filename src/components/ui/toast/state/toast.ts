import { createUniqueId } from "solid-js";
import type { JSX } from "@solidjs/web";
import type {
  ExternalToast,
  PromiseData,
  PromiseT,
} from "../Toast/Toast.types";
import { createPromiseToast } from "./promise-toast";
import {
  createToast,
  dismissToast,
  getHistory,
  getToasts,
  removeToast,
  useSonner,
} from "./store";

const toastFunction = (message: JSX.Element, data?: ExternalToast) =>
  createToast({ ...data, message });

export const toast = Object.assign(toastFunction, {
  success: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, type: "success", message }),
  info: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, type: "info", message }),
  warning: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, type: "warning", message }),
  error: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, type: "error", message }),
  loading: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, type: "loading", message }),
  message: (message: JSX.Element, data?: ExternalToast) =>
    createToast({ ...data, message }),
  custom: (jsx: (id: string) => JSX.Element, data?: ExternalToast) => {
    const id = data?.id ?? createUniqueId();
    return createToast({ ...data, id, jsx: jsx(id) });
  },
  dismiss: dismissToast,
  promise: <Data = any>(promise: PromiseT<Data>, data?: PromiseData<Data>) =>
    createPromiseToast(promise, data, {
      show: createToast,
      dismiss: dismissToast,
    }) as string,
  getToasts,
  getHistory,
  remove: removeToast,
});

export { dismissToast, getHistory, getToasts, removeToast, useSonner };
