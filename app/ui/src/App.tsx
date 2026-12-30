import { useCallback } from "react";
import { JobCard } from "./components/JobCard";
import type { Bridge, Snapshot } from "./lib/types";
import { useAnnouncements } from "./lib/useAnnouncements";
import { useDocumentHidden } from "./lib/useDocumentHidden";
import { usePanelHeight } from "./lib/usePanelHeight";
import { useRenderedCards } from "./lib/useRenderedCards";
import { useSettleAnimation } from "./lib/useSettleAnimation";

const WINDOW_WIDTH = 340;
const COMPACT_WINDOW_WIDTH = 300;

function report(command: string) {
  return (error: unknown) => {
    console.error(`${command} failed`, error);
  };
}

export function App({ snapshot, bridge }: { snapshot: Snapshot; bridge: Bridge }) {
  const { compact, anchor, tasks } = snapshot;
  const { rendered, removeExited } = useRenderedCards(tasks);
  const announcements = useAnnouncements(tasks);
  const hidden = useDocumentHidden();

  const { viewport, content, overflowing } = usePanelHeight({
    windowWidth: compact ? COMPACT_WINDOW_WIDTH : WINDOW_WIDTH,
    empty: rendered.length === 0,
    exiting: rendered.some((entry) => entry.exiting),
    setPanelHeight: bridge.setPanelHeight,
  });

  useSettleAnimation(content, rendered, anchor);

  const hide = useCallback(
    (id: string) => {
      bridge.hideCard(id).catch(report("hide_card"));
    },
    [bridge],
  );
  const drag = useCallback(() => {
    bridge.startDrag().catch(report("start_drag"));
  }, [bridge]);

  return (
    <div className="panel" data-hidden={hidden || undefined}>
      <div
        ref={viewport}
        className="viewport"
        data-anchor={anchor}
        data-overflowing={overflowing || undefined}
      >
        <ul ref={content} className="list" aria-label="Jobs">
          {rendered.map(({ card, exiting }) => (
            <JobCard
              key={card.id}
              card={card}
              compact={compact}
              exiting={exiting}
              onHide={hide}
              onDrag={drag}
              onExited={removeExited}
            />
          ))}
        </ul>
      </div>
      <div role="status" aria-live="polite" aria-atomic="false" className="sr-only">
        {announcements.map(({ key, text }) => (
          <p key={key}>{text}</p>
        ))}
      </div>
    </div>
  );
}
