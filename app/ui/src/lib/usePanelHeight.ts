import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

/** Time that Rust gets to resize the window before the list becomes scrollable. */
const RESIZE_GRACE_MS = 150;
const MAX_TEXT_SCALE = 2.25;

interface Options {
  /** Width of the window in logical pixels. */
  windowWidth: number;
  empty: boolean;
  /** True while a card plays its exit. The window then shrinks once, after the exit. */
  exiting: boolean;
  setPanelHeight: (height: number) => Promise<void>;
}

/**
 * Windows text scaling zooms the page, so a CSS pixel is then larger than a logical pixel.
 * The window has a fixed logical width, which gives the factor.
 */
export function textScale(windowWidth: number, cssWidth: number): number {
  if (cssWidth <= 0) return 1;
  return Math.min(MAX_TEXT_SCALE, Math.max(1, windowWidth / cssWidth));
}

/** Tells Rust the wanted height. `overflowing` means that the content does not fit on the screen. */
export function usePanelHeight(options: Options) {
  const viewport = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLUListElement>(null);
  const latest = useRef(options);
  const sent = useRef<number | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const [overflowing, setOverflowing] = useState(false);

  const measure = useCallback(() => {
    if (!viewport.current || !content.current) return;
    const { empty, exiting, windowWidth, setPanelHeight } = latest.current;
    const cssHeight = empty ? 0 : content.current.getBoundingClientRect().height;
    const height = Math.ceil(cssHeight * textScale(windowWidth, viewport.current.offsetWidth));

    if (height !== sent.current && !(exiting && height < (sent.current ?? 0))) {
      sent.current = height;
      setPanelHeight(height).catch((error: unknown) => {
        console.error("set_panel_height failed", error);
      });
    }

    const fits = cssHeight <= viewport.current.clientHeight + 1;
    window.clearTimeout(timer.current);
    if (fits) setOverflowing(false);
    else timer.current = window.setTimeout(setOverflowing, RESIZE_GRACE_MS, true);
  }, []);

  const { empty, exiting, windowWidth } = options;
  useLayoutEffect(() => {
    latest.current = options;
  });
  useLayoutEffect(measure, [measure, empty, exiting, windowWidth]);

  useEffect(() => {
    const observer = new ResizeObserver(measure);
    if (viewport.current) observer.observe(viewport.current);
    if (content.current) observer.observe(content.current);
    return () => {
      observer.disconnect();
      window.clearTimeout(timer.current);
    };
  }, [measure]);

  return { viewport, content, overflowing };
}
