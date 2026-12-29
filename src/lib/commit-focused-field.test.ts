import { describe, expect, test, vi } from "vitest";

import { commitFocusedField } from "./commit-focused-field";

describe("commitFocusedField", () => {
  test("blurs to commit, flushes, then restores focus", () => {
    const order: string[] = [];
    const control = {
      blur: () => order.push("blur"),
      focus: vi.fn(() => order.push("focus")),
      isConnected: true,
    };

    commitFocusedField({
      activeElement: control,
      flush: () => order.push("flush"),
    });

    expect(order).toEqual(["blur", "flush", "focus"]);
    expect(control.focus).toHaveBeenCalledWith({ preventScroll: true });
  });

  test("does not refocus a control that left the DOM", () => {
    const control = {
      blur: vi.fn(),
      focus: vi.fn(),
      isConnected: false,
    };

    commitFocusedField({ activeElement: control, flush: () => {} });

    expect(control.blur).toHaveBeenCalledTimes(1);
    expect(control.focus).not.toHaveBeenCalled();
  });

  test("flushes even when nothing is focused", () => {
    const flush = vi.fn();

    commitFocusedField({ activeElement: null, flush });

    expect(flush).toHaveBeenCalledTimes(1);
  });
});
