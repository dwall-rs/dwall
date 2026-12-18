// Responsibility: Theme thumbnail (through mirror + local cache), fetched by wallpaper index. Every thumbnail display goes through it.
//       Note: a custom theme that ships no `thumbnails/` resolves to its full-size
//       frames — deliberate, because showing the right frame beats showing a
//       placeholder until thumbnail generation exists (docs/custom-themes.md).
//       They are decoded lazily, so only the visible ones cost anything.
import { createEffect, createSignal } from "solid-js";
import type { JSX } from "@solidjs/web";
import { getOrSaveCachedThumbnails, mirrorUrl } from "@/ipc";
import { catalogStore } from "@/store/catalog.store";
import { settingsStore } from "@/store/settings.store";
import { Skeleton } from "@neut/ui/components/skeleton";
import { WallpaperImage } from "./WallpaperImage";

/** Only surface the skeleton once loading takes longer than this, to avoid flashing on cached thumbnails. */
const SKELETON_DELAY_MS = 120;

interface Props {
  themeId: string;
  index?: number;
  fit?: "cover" | "contain";
  class?: string;
  fallback?: JSX.Element;
  /** Fired after the thumbnail image has decoded. */
  onLoad?: () => void;
}

/** Resolves one frame of a theme to a URL the image element can show, or null. */
const resolveThumbnail = async (
  id: string,
  index: number,
): Promise<string | null> => {
  const theme = catalogStore.themes.find((t) => t.id === id);
  const url = theme?.thumbnails[index];
  if (!url) return null;
  // Custom themes: thumbnails are local paths, served straight through the asset protocol — no mirroring or caching needed.
  if (theme?.source === "custom") return url;
  const mirrored = await mirrorUrl(
    url,
    settingsStore.config?.network ?? undefined,
  );
  return await getOrSaveCachedThumbnails(id, index, mirrored);
};

export function ThemeThumbnail(props: Props) {
  const [src, setSrc] = createSignal<string | null>(null);
  const [loading, setLoading] = createSignal(true);

  // Resolve the requested frame. A newer request supersedes the older one, so a late
  // answer can never overwrite the picture the user is looking at.
  createEffect(
    () => [props.themeId, props.index ?? 0] as const,
    ([id, index]) => {
      let cancelled = false;
      setLoading(true);
      resolveThumbnail(id, index)
        .catch(() => null)
        .then((url) => {
          if (cancelled) return;
          setSrc(url);
          setLoading(false);
        });
      return () => {
        cancelled = true;
      };
    },
  );

  const [showSkeleton, setShowSkeleton] = createSignal(false);
  createEffect(
    () => loading(),
    (isLoading) => {
      if (!isLoading) {
        setShowSkeleton(false);
        return;
      }
      const timer = setTimeout(() => setShowSkeleton(true), SKELETON_DELAY_MS);
      return () => clearTimeout(timer);
    },
  );

  return (
    <WallpaperImage
      path={src()}
      fit={props.fit}
      class={props.class}
      onLoad={props.onLoad}
      fallback={
        props.fallback ??
        (showSkeleton() ? (
          <Skeleton class="h-full w-full rounded-none" />
        ) : undefined)
      }
    />
  );
}
