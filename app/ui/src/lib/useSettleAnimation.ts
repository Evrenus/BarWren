import { useLayoutEffect, useRef } from "react";
import type { RefObject } from "react";
import type { Anchor } from "./types";
import type { RenderedCard } from "./useRenderedCards";

const TIMING = { duration: 220, easing: "cubic-bezier(0.1, 0.9, 0.2, 1)" };

/**
 * New cards push the others away from the edge that stays in place. The layout changes at once,
 * so Rust gets the final height only one time, and the pushed cards glide from their old place.
 * Until the window has grown they are still inside it.
 */
export function useSettleAnimation(
  list: RefObject<HTMLUListElement | null>,
  rendered: RenderedCard[],
  anchor: Anchor,
) {
  const before = useRef<ReadonlySet<string>>(new Set());

  useLayoutEffect(() => {
    const known = before.current;
    before.current = new Set(rendered.map((entry) => entry.card.id));
    if (!list.current || rendered.every((entry) => known.has(entry.card.id))) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

    const items = [...list.current.children];
    const order = rendered.map((entry, i) => ({
      isNew: !known.has(entry.card.id),
      item: items[i],
    }));
    if (anchor === "bottom") order.reverse();

    let pushed = 0;
    for (const { isNew, item } of order) {
      if (!(item instanceof HTMLElement)) continue;
      if (isNew) {
        pushed += item.offsetHeight;
      } else if (pushed > 0) {
        const from = anchor === "top" ? -pushed : pushed;
        // `add`: a second new card can come while the cards still glide.
        item.animate([{ transform: `translateY(${from}px)` }, { transform: "none" }], {
          ...TIMING,
          composite: "add",
        });
      }
    }
  }, [list, rendered, anchor]);
}
