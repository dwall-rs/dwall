import type { JSX } from "@solidjs/web";
import { createCn } from "cn/config";

/// Our type scale names (`--text-*` in `styles/index.css`) are not in Tailwind's
/// default size scale, and `cn`'s default tables read an unknown `text-*` class as a
/// text colour. A component that
/// passed `text-body-sm` next to `text-muted-foreground` therefore lost the size and
/// fell back to the inherited 16px. Registering the names as sizes makes them merge
/// as sizes; everything else keeps `cn`'s default behaviour.
const merge = createCn({
  extend: {
    theme: {
      text: [
        "caption",
        "label",
        "body-sm",
        "body",
        "subtitle",
        "subhead",
        "card-title",
        "heading",
        "title",
        "page-title",
        "display",
        "hero",
      ],
    },
  },
});

export const clsx = (...classes: JSX.ClassValue[]): string => merge(...classes);
