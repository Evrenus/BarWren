import type { Card, Progress, Source } from "./types";

const SOURCE_NAMES: Record<Source, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  other: "Other",
};

export function sourceName(source: Source): string {
  return SOURCE_NAMES[source];
}

/** `0:09`, `2:14`, `1:02:14` */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = String(total % 60).padStart(2, "0");
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}`
    : `${minutes}:${seconds}`;
}

function hoursAndMinutes(minutes: number): string {
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest === 0 ? `${hours} h` : `${hours} h ${rest} min`;
}

/** `40 s left`, `About 2 min left`, `About 1 h 5 min left` */
export function formatEta(seconds: number, short = false): string {
  const whole = Math.max(1, Math.ceil(seconds));
  if (whole < 60) return `${whole} s left`;
  const minutes = Math.round(whole / 60);
  const amount = minutes < 60 ? `${minutes} min` : hoursAndMinutes(minutes);
  return short ? `${amount} left` : `About ${amount} left`;
}

/** `No update for 10m`, `No update for 1h 5m` */
export function formatStale(minutes: number): string {
  const whole = Math.max(1, Math.floor(minutes));
  if (whole < 60) return `No update for ${whole}m`;
  const rest = whole % 60;
  return `No update for ${Math.floor(whole / 60)}h${rest === 0 ? "" : ` ${rest}m`}`;
}

/** Filled part of the bar from 0 to 1, or null when the job does not know it. */
export function progressFraction(progress: Progress): number | null {
  switch (progress.kind) {
    case "unknown":
      return null;
    case "percent":
      return Math.min(1, Math.max(0, progress.value / 100));
    case "steps":
      return progress.total > 0
        ? Math.min(1, Math.max(0, progress.current / progress.total))
        : null;
  }
}

export interface ProgressValue {
  /** The strong part: `42`, `3`, `2:14`. */
  main: string;
  /** The quiet part that follows it: `%`, `/15`. */
  unit: string;
  /** The widest text this job can show, to reserve the width. */
  reserve: string;
}

export function progressValue(card: Card): ProgressValue {
  const { progress } = card;
  switch (progress.kind) {
    case "percent": {
      // Rounded down, so that 100% appears only when it is true.
      const percent = Math.floor(Math.min(100, Math.max(0, progress.value)));
      return { main: String(percent), unit: "%", reserve: "100%" };
    }
    case "steps":
      return {
        main: String(progress.current),
        unit: `/${progress.total}`,
        reserve: `${progress.total}/${progress.total}`,
      };
    case "unknown": {
      const elapsed = formatElapsed(card.elapsed_ms);
      const zeros = elapsed.replace(/\d/g, "0");
      return { main: elapsed, unit: "", reserve: zeros.length < 5 ? "00:00" : zeros };
    }
  }
}
