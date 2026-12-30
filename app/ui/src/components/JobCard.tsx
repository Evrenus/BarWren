import { useEffect, useId } from "react";
import type { MouseEvent, PointerEvent } from "react";
import { formatElapsed, formatEta, formatStale, sourceName } from "../lib/format";
import type { Card } from "../lib/types";
import { ProgressBar } from "./ProgressBar";
import { ProgressValue } from "./ProgressValue";

/** Must cover the exit animation in styles.css. */
export const EXIT_MS = 240;

interface Props {
  card: Card;
  compact: boolean;
  exiting: boolean;
  onHide: (id: string) => void;
  onDrag: () => void;
  onExited: (id: string) => void;
}

/** Keeps keyboard users in the list when the card that has the focus goes away. */
function focusNeighbour(button: HTMLElement) {
  const item = button.closest("li");
  const neighbour = item?.nextElementSibling ?? item?.previousElementSibling;
  neighbour?.querySelector("button")?.focus();
}

function statusText(card: Card, compact: boolean): string | null {
  if (card.state === "succeeded") return compact ? null : `in ${formatElapsed(card.elapsed_ms)}`;
  if (card.state === "failed") return null;
  if (card.stale_minutes !== null) return formatStale(card.stale_minutes);
  if (card.eta_seconds !== null) return formatEta(card.eta_seconds, compact);
  if (compact) return null;
  // With unknown progress the large value already shows the time.
  return card.progress.kind === "unknown" ? "elapsed" : `${formatElapsed(card.elapsed_ms)} elapsed`;
}

export function JobCard({ card, compact, exiting, onHide, onDrag, onExited }: Props) {
  const titleId = useId();
  const { id, title, project, state } = card;

  // A timer and not `animationend`, because animations stand still while the window is hidden.
  useEffect(() => {
    if (!exiting) return;
    const timer = window.setTimeout(onExited, EXIT_MS, id);
    return () => {
      window.clearTimeout(timer);
    };
  }, [exiting, id, onExited]);

  const drag = (event: PointerEvent<HTMLElement>) => {
    if (event.button !== 0 || !event.isPrimary) return;
    if (event.target instanceof Element && event.target.closest("button")) return;
    onDrag();
  };

  const hide = (event: MouseEvent<HTMLButtonElement>) => {
    // `detail` is 0 when the keyboard caused the click.
    if (event.detail === 0) focusNeighbour(event.currentTarget);
    onHide(id);
  };

  const status = statusText(card, compact);
  const heading = (
    <p id={titleId} className="title" dir="auto" title={title}>
      {title}
    </p>
  );
  const hideButton = (
    <button
      type="button"
      className="hide"
      aria-label={`Hide ${title}`}
      title="Hides this card. The job keeps running."
      onClick={hide}
    >
      Hide
    </button>
  );
  const message = state === "failed" && card.message && (
    <p className="message" dir="auto" title={card.message}>
      {card.message}
    </p>
  );
  const stale = state === "running" && card.stale_minutes !== null;

  return (
    <li className="item" data-exiting={exiting || undefined} inert={exiting}>
      <div className="item-clip">
        {/* Moving the window is a pointer-only convenience, no content depends on it. */}
        <article
          className="card"
          aria-labelledby={titleId}
          data-state={state}
          data-stale={stale || undefined}
          data-compact={compact || undefined}
          onPointerDown={drag}
        >
          {compact ? (
            <>
              <div className="line">
                <div className="line-text">
                  {heading}
                  {message}
                  {status && <p className="status">{status}</p>}
                </div>
                {hideButton}
                <ProgressValue card={card} />
              </div>
              {state !== "failed" && <ProgressBar card={card} labelledBy={titleId} />}
            </>
          ) : (
            <>
              <div className="head">
                <div className="head-text">
                  {heading}
                  <div className="origin">
                    <p className="origin-text">
                      {sourceName(card.source)}
                      {project && (
                        <>
                          <span aria-hidden="true"> · </span>
                          <bdi title={project}>{project}</bdi>
                        </>
                      )}
                    </p>
                    {hideButton}
                  </div>
                </div>
                <ProgressValue card={card} />
              </div>
              {state === "failed" ? (
                message
              ) : (
                <>
                  <ProgressBar card={card} labelledBy={titleId} />
                  <div className="foot">
                    <p className="step" dir="auto" title={card.step ?? undefined}>
                      {state === "succeeded" ? (card.message ?? card.step) : card.step}
                    </p>
                    {status && <p className="status">{status}</p>}
                  </div>
                </>
              )}
            </>
          )}
        </article>
      </div>
    </li>
  );
}
