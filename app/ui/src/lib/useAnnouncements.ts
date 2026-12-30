import { useState } from "react";
import type { Card, CardState } from "./types";

export interface Announcement {
  key: number;
  text: string;
}

const KEEP = 4;
/** More than the jobs that Rust allows at the same time. */
const REMEMBERED = 256;

/** The last announced state of each card, the most recent card last. */
type Seen = ReadonlyMap<string, CardState>;

/** Only a start, a success and a failure are worth an interruption. */
export function describeChanges(states: Seen, after: Card[]): string[] {
  return after.flatMap((card) => {
    if (states.get(card.id) === card.state) return [];
    switch (card.state) {
      case "running":
        return [`Started: ${card.title}`];
      case "succeeded":
        return [`Done: ${card.title}`];
      case "failed":
        return [`Failed: ${card.title}${card.message ? `. ${card.message}` : ""}`];
    }
  });
}

/** Cards also leave when the user hides them, so a missing card stays known for a while. */
export function remember(states: Seen, tasks: Card[]): Seen {
  const next = new Map(states);
  for (const { id, state } of tasks) {
    next.delete(id);
    next.set(id, state);
  }
  return new Map([...next].slice(-REMEMBERED));
}

export function useAnnouncements(tasks: Card[]): Announcement[] {
  const [seen, setSeen] = useState<Card[]>([]);
  const [states, setStates] = useState<Seen>(new Map());
  const [log, setLog] = useState<{ next: number; items: Announcement[] }>({ next: 0, items: [] });

  if (seen !== tasks) {
    setSeen(tasks);
    setStates(remember(states, tasks));
    const texts = describeChanges(states, tasks);
    if (texts.length > 0) {
      setLog({
        next: log.next + texts.length,
        items: [...log.items, ...texts.map((text, i) => ({ key: log.next + i, text }))].slice(
          -KEEP,
        ),
      });
    }
  }
  return log.items;
}
