import type { JSX } from "@solidjs/web";
import type {
  Position,
  SwipeDirection,
  ToastIcons,
  ToastClassnames,
  ToastVariant,
} from "../Toast/Toast.types";

export type Offset =
  | {
      top?: string | number;
      right?: string | number;
      bottom?: string | number;
      left?: string | number;
    }
  | string
  | number;

export interface ToastOptions {
  class?: string;

  variant?: ToastVariant;
  closeButton?: boolean;
  descriptionClass?: string;
  style?: JSX.CSSProperties;
  cancelButtonStyle?: JSX.CSSProperties;
  actionButtonStyle?: JSX.CSSProperties;
  duration?: number;
  classes?: ToastClassnames;
  closeButtonAriaLabel?: string;
  toasterId?: string;
}

export interface ToasterProps {
  id?: string;
  invert?: boolean;

  theme?: "light" | "dark" | "system";
  position?: Position;
  hotkey?: string[];

  variant?: ToastVariant;

  richColors?: boolean;
  expand?: boolean;
  duration?: number;
  gap?: number;
  visibleToasts?: number;
  closeButton?: boolean;
  toastOptions?: ToastOptions;
  class?: string;
  style?: JSX.CSSProperties;
  offset?: Offset;
  mobileOffset?: Offset;
  dir?: "rtl" | "ltr" | "auto";
  swipeDirections?: SwipeDirection[];
  icons?: ToastIcons;
  customAriaLabel?: string;
  containerAriaLabel?: string;
}
