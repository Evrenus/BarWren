import { useCallback, useState } from "react";
import type { Card } from "./types";

export interface RenderedCard {
  card: Card;
  exiting: boolean;
}

/**
 * Joins the new cards with the cards that Rust removed but that still play their exit.
 * A leaving card keeps its place directly above the card that was below it.
 */
export function mergeCards(rendered: RenderedCard[], tasks: Card[]): RenderedCard[] {
  const visible = new Set(tasks.map((card) => card.id));
  const result: RenderedCard[] = tasks.map((card) => ({ card, exiting: false }));
  for (let i = rendered.length - 1; i >= 0; i--) {
    const entry = rendered[i];
    if (!entry || visible.has(entry.card.id)) continue;
    const below = rendered[i + 1];
    const index = below ? result.findIndex((r) => r.card.id === below.card.id) : result.length;
    result.splice(index, 0, { card: entry.card, exiting: true });
  }
  return result;
}

export function useRenderedCards(tasks: Card[]) {
  const [seen, setSeen] = useState(tasks);
  const [rendered, setRendered] = useState(() => mergeCards([], tasks));

  if (seen !== tasks) {
    setSeen(tasks);
    setRendered(mergeCards(rendered, tasks));
  }

  const removeExited = useCallback((id: string) => {
    setRendered((current) => current.filter((r) => !(r.exiting && r.card.id === id)));
  }, []);

  return { rendered, removeExited };
}
