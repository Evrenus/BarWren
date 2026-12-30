/** The contract with the Rust side. Field names match its JSON. */

export type Source = "claude-code" | "codex" | "other";
export type CardState = "running" | "succeeded" | "failed";

export type Progress =
  | { kind: "unknown" }
  | { kind: "percent"; value: number }
  | { kind: "steps"; current: number; total: number };

export interface Card {
  id: string;
  title: string;
  source: Source;
  project: string | null;
  step: string | null;
  state: CardState;
  progress: Progress;
  elapsed_ms: number;
  eta_seconds: number | null;
  stale_minutes: number | null;
  message: string | null;
}

/** The edge of the window that stays in place when its height changes. */
export type Anchor = "top" | "bottom";

export interface Snapshot {
  compact: boolean;
  anchor: Anchor;
  /** Visible cards, newest first. */
  tasks: Card[];
}

export interface Bridge {
  subscribe: (onSnapshot: (snapshot: Snapshot) => void) => Promise<void>;
  hideCard: (id: string) => Promise<void>;
  /** Height that the content wants, in logical pixels. */
  setPanelHeight: (height: number) => Promise<void>;
  startDrag: () => Promise<void>;
}
