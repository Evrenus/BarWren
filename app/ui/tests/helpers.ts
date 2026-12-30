import type { Card } from "../src/lib/types";

export function makeCard(rest: Partial<Card> = {}): Card {
  return {
    id: "a",
    title: "Render intro video",
    source: "claude-code",
    project: "studio-site",
    step: "Encoding frames",
    state: "running",
    progress: { kind: "percent", value: 42 },
    elapsed_ms: 134_000,
    eta_seconds: null,
    stale_minutes: null,
    message: null,
    ...rest,
  };
}
