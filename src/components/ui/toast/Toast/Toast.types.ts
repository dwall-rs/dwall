import type { JSX } from "@solidjs/web";

export type ToastTypes =
  | "success"
  | "info"
  | "warning"
  | "error"
  | "loading"
  | "default";

export type ToastVariant = "popover" | "semantic" | "colored";

export type Position =
  | "top-left"
  | "top-right"
  | "bottom-left"
  | "bottom-right"
  | "top-center"
  | "bottom-center";

export type Theme = "light" | "dark";
export type SwipeDirection = "top" | "right" | "bottom" | "left";

export interface Action {
  label: JSX.Element;
  onClick: JSX.EventHandler<HTMLButtonElement, MouseEvent>;
  actionButtonStyle?: JSX.CSSProperties;
}

export interface ToastIcons {
  success?: JSX.Element;
  info?: JSX.Element;
  warning?: JSX.Element;
  error?: JSX.Element;
  loading?: JSX.Element;
  close?: JSX.Element;
}

export interface ToastClassnames {
  toast?: string;
  title?: string;
  description?: string;
  loader?: string;
  cancelButton?: string;
  actionButton?: string;
  closeButton?: string;
  success?: string;
  error?: string;
  info?: string;
  warning?: string;
  loading?: string;
  default?: string;
  content?: string;
  icon?: string;
}

export type PromiseT<Data = any> = Promise<Data> | (() => Promise<Data>);

export type PromiseTResult<Data = any> =
  | string
  | JSX.Element
  | ((data: Data) => JSX.Element | string | Promise<JSX.Element | string>);

export interface PromiseData<ToastData = any> {
  loading?: string | JSX.Element;
  success?: PromiseTResult<ToastData>;
  error?: PromiseTResult;
  description?: PromiseTResult;
  finally?: () => void | Promise<void>;
}

export interface ToastT {
  id: string;
  toasterId?: string;
  title?: JSX.Element | (() => JSX.Element);
  description?: JSX.Element | (() => JSX.Element);
  type?: ToastTypes;
  icon?: JSX.Element;
  jsx?: JSX.Element;

  variant?: ToastVariant;

  richColors?: boolean;
  invert?: boolean;
  closeButton?: boolean;
  dismissible?: boolean;
  duration?: number;
  delete?: boolean;
  action?: Action | JSX.Element;
  cancel?: Action | JSX.Element;
  onDismiss?: (toast: ToastT) => void;
  onAutoClose?: (toast: ToastT) => void;
  promise?: PromiseT;
  style?: JSX.CSSProperties;
  class?: string;
  classes?: ToastClassnames;
  descriptionClass?: string;
  position?: Position;
  testId?: string;
}

export type ExternalToast = Omit<
  ToastT,
  "id" | "type" | "title" | "jsx" | "delete" | "promise"
> & {
  id?: string;
  toasterId?: string;
};

export interface ToastProps {
  toast: ToastT;
  closeButton: boolean;
  duration?: number;
  class?: string;
  icons?: ToastIcons;
  closeButtonAriaLabel?: string;

  variant?: ToastVariant;
  defaultRichColors?: boolean;
  onRemove: (id: string) => void;
  index: number;
  total: number;
  expanded: boolean;
  position: Position;
  gap: number;
}

export const isAction = (
  action: Action | JSX.Element | undefined,
): action is Action => {
  return (action as Action)?.label !== undefined;
};
