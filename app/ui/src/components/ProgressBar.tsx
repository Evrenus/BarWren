import { progressFraction } from "../lib/format";
import type { Card } from "../lib/types";
import { BarRunner } from "./BarRunner";

/** The perch line of a card. Only `transform` changes, so the compositor does the work. */
export function ProgressBar({ card, labelledBy }: { card: Card; labelledBy: string }) {
  const { progress } = card;
  const fraction = card.state === "succeeded" ? 1 : progressFraction(progress);

  if (fraction === null) {
    return (
      <div role="progressbar" aria-labelledby={labelledBy} className="bar" data-kind="unknown">
        <BarRunner still={card.stale_minutes !== null} />
      </div>
    );
  }

  const steps = progress.kind === "steps" && progress.total > 0 ? progress : null;
  const max = steps ? steps.total : 100;
  const now = Math.floor(fraction * max + 1e-9);
  return (
    <div
      role="progressbar"
      aria-labelledby={labelledBy}
      aria-valuemin={0}
      aria-valuemax={max}
      aria-valuenow={now}
      aria-valuetext={steps ? `${now} of ${max}` : `${now}%`}
      className="bar"
    >
      <div
        className="bar-fill"
        style={{ transform: `translateX(${(fraction * 100 - 100).toFixed(2)}%)` }}
      />
    </div>
  );
}
