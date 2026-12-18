import { createSignal, createMemo, createEffect } from "solid-js";
import { createPositioner, type Positioner, type Rect } from "~/lib";
import { useTooltipContext } from "../Tooltip/Tooltip.context";
import { createTooltipMiddleware, toPlacement } from "./TooltipContent.utils";
import { usePresence } from "./usePresence";
import type { TooltipContentProps } from "./TooltipContent.types";

export interface UseTooltipContentResult {
  ctx: ReturnType<typeof useTooltipContext>;
  pos: Positioner;

  isVisible: () => boolean;

  mounted: () => boolean;

  animationState: () => "open" | "closed";
  arrowElement: () => Element | undefined;
  setArrowElement: (el: Element) => void;

  contentElement: () => HTMLElement | undefined;
  setContentElement: (el: HTMLElement) => void;

  slideStyle: () => { transform?: string; transition?: string };
}

export function useTooltipContent(
  props: () => TooltipContentProps,
): UseTooltipContentResult {
  const ctx = useTooltipContext("TooltipContent");
  const [arrowElement, setArrowElement] = createSignal<Element>();
  const [contentElement, setContentElement] = createSignal<HTMLElement>();

  const pos = createPositioner(ctx.reference, ctx.floating, {
    placement: () =>
      toPlacement(
        props().side ?? "top",
        props().align ?? "center",
        props().dir,
      ),
    strategy: "fixed",
    middleware: () =>
      createTooltipMiddleware({
        sideOffset: props().sideOffset ?? 4,
        alignOffset: props().alignOffset ?? 0,
        collisionPadding: props().collisionPadding ?? 8,
        arrowElement,
      }),
  });

  const isVisible = createMemo(
    () => ctx.open() && !pos.middlewareData().hide?.referenceHidden,
  );

  const [animationState, setAnimationState] = createSignal<"open" | "closed">(
    "closed",
  );

  // Opening waits one frame so the arrow has mounted and registered itself with the
  // arrow middleware before the CSS animation starts; closing is immediate.
  createEffect(
    () => isVisible(),
    (visible) => {
      if (!visible) {
        setAnimationState("closed");
        return;
      }

      const raf = requestAnimationFrame(() => setAnimationState("open"));

      return () => cancelAnimationFrame(raf);
    },
  );

  const [slideOffset, setSlideOffset] = createSignal<{
    x: number;
    y: number;
  }>();

  const mounted = usePresence({
    visible: isVisible,
    element: contentElement,
    consumeSuppressExitAnimation: () => ctx.consumeSuppressExitAnimation(),
  });

  // A claimed rect is consumed once, by identity: clearing pendingSlideFrom from the
  // effect would write a source the same effect reads, and an autoUpdate reposition
  // must not replay the slide from the old tooltip.
  const consumedSlideFrom = new WeakSet<Rect>();

  createEffect(
    () => {
      if (!mounted()) return undefined;
      const from = ctx.pendingSlideFrom();
      if (!from) return undefined;
      if (!pos.isPositioned()) return undefined;

      return { from, x: pos.x(), y: pos.y() };
    },
    (state) => {
      if (!state || consumedSlideFrom.has(state.from)) return;
      consumedSlideFrom.add(state.from);

      const dx = state.from.x - state.x;
      const dy = state.from.y - state.y;

      setSlideOffset({ x: dx, y: dy });

      requestAnimationFrame(() => setSlideOffset({ x: 0, y: 0 }));
    },
  );

  const slideStyle = createMemo(() => {
    const offset = slideOffset();
    if (!offset) return {};
    const atRest = offset.x === 0 && offset.y === 0;
    return {
      transform: `translate(${offset.x}px, ${offset.y}px)`,

      transition: atRest ? "transform 150ms ease" : undefined,
    };
  });

  return {
    ctx,
    pos,
    isVisible,
    mounted,
    animationState,
    arrowElement,
    setArrowElement,
    contentElement,
    setContentElement,
    slideStyle,
  };
}
