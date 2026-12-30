import { progressValue } from "../lib/format";
import type { Card } from "../lib/types";

function sizeOf(reserve: string): "large" | "medium" | "small" {
  if (reserve.length <= 5) return "large";
  return reserve.length <= 7 ? "medium" : "small";
}

/** The dominant element of a card: progress, elapsed time, or the result. */
export function ProgressValue({ card }: { card: Card }) {
  if (card.state === "succeeded") {
    return (
      <span className="value value-result">
        <svg className="check" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M2.5 8.5 6.5 12.5 13.5 4" pathLength={1} />
        </svg>
        Done
      </span>
    );
  }
  if (card.state === "failed") return <span className="value value-result">Failed</span>;

  const { main, unit, reserve } = progressValue(card);
  return (
    // The hidden copy of the widest text keeps the width while the digits change.
    <span className="value" data-reserve={reserve} data-size={sizeOf(reserve)}>
      <span>
        {main}
        {unit && <span className="value-unit">{unit}</span>}
      </span>
    </span>
  );
}
