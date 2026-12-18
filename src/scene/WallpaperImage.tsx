// Responsibility: Wallpaper image (local file). Shows a placeholder when path is empty (customizable),
//               and a delayed skeleton while the image is still decoding.
import { createEffect, createSignal, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { assetUrl } from "@/ipc";
import { Skeleton } from "@neut/ui/components/skeleton";
import { clsx } from "@/utils";

/** Only surface the skeleton once loading takes longer than this, to avoid flashing on instant/cached images. */
const SKELETON_DELAY_MS = 120;

interface Props {
  path: string | null;
  fit?: "cover" | "contain";
  class?: string;
  fallback?: JSX.Element;
  /** Fired after the `<img>` has decoded; used by the preview crossfade. */
  onLoad?: () => void;
}

export function WallpaperImage(props: Props) {
  const [loaded, setLoaded] = createSignal(false);
  const [errored, setErrored] = createSignal(false);
  const [showSkeleton, setShowSkeleton] = createSignal(false);

  // Reset when the source changes so a new image shows its loading state again.
  createEffect(
    () => props.path,
    () => {
      setLoaded(false);
      setErrored(false);
    },
  );

  createEffect(
    () => loaded() || errored(),
    (settled) => {
      if (settled) {
        setShowSkeleton(false);
        return;
      }
      const timer = setTimeout(() => setShowSkeleton(true), SKELETON_DELAY_MS);
      return () => clearTimeout(timer);
    },
  );

  const placeholder = () =>
    props.fallback ?? (
      <div class={clsx("h-full w-full bg-card", props.class)} />
    );

  return (
    <Show when={props.path} fallback={placeholder()}>
      {(path) => (
        // A path that is on disk but will not decode — or that has gone since the catalog
        // was read — has to land on the same placeholder as a missing one: the browser's
        // broken-image icon is not a wallpaper. Reporting an error as a load also left
        // the fallback below as dead code, since it only ever ran for a null path.
        <Show when={!errored()} fallback={placeholder()}>
          <div class="relative h-full w-full">
            <img
              src={assetUrl(path())}
              alt=""
              // The wallpaper strip shows a theme's frames in a horizontal scroller,
              // and a custom theme without a `thumbnails/` directory resolves them to
              // full-size images: decoding every one of them up front is dozens of
              // 4K bitmaps for tiles the user has not scrolled to yet.
              loading="lazy"
              decoding="async"
              onLoad={() => {
                setLoaded(true);
                props.onLoad?.();
              }}
              onError={() => setErrored(true)}
              class={clsx(
                "block h-full w-full",
                props.fit === "contain" ? "object-contain" : "object-cover",
                props.class,
              )}
            />
            <Show when={showSkeleton()}>
              <Skeleton class="absolute inset-0 h-full w-full rounded-none" />
            </Show>
          </div>
        </Show>
      )}
    </Show>
  );
}
