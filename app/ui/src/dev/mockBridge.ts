import type { Anchor, Bridge, Card, Snapshot } from "../lib/types";
import "./mock.css";

const TICK_MS = 1000;

function card(id: string, title: string, rest: Partial<Card> = {}): Card {
  return {
    id,
    title,
    source: "claude-code",
    project: "studio-site",
    step: null,
    state: "running",
    progress: { kind: "unknown" },
    elapsed_ms: 134_000,
    eta_seconds: null,
    stale_minutes: null,
    message: null,
    ...rest,
  };
}

const percent = card("percent", "Render intro video", {
  step: "Encoding frames",
  progress: { kind: "percent", value: 42 },
  eta_seconds: 118,
});
const steps = card("steps", "Run integration tests", {
  source: "codex",
  project: "billing-api",
  step: "invoices.test.ts",
  progress: { kind: "steps", current: 3, total: 15 },
  eta_seconds: 40,
});
const unknown = card("unknown", "Build release bundle", {
  source: "other",
  project: "desktop",
  step: "Linking",
});
const failure = card("failure", "Deploy preview", {
  project: "docs",
  state: "failed",
  progress: { kind: "percent", value: 71 },
  message: "Exit code 1: the type check found 3 errors in src/routes/index.tsx",
});
const success = card("success", "Generate thumbnails", {
  step: "Writing files",
  state: "succeeded",
  progress: { kind: "steps", current: 24, total: 24 },
});
const stale = card("stale", "Transcode archive", {
  source: "codex",
  project: "media-tools",
  step: "Second pass",
  progress: { kind: "percent", value: 63 },
  stale_minutes: 10,
});

const scenes: Record<string, Card[]> = {
  mixed: [percent, steps, unknown, stale, failure, success],
  percent: [percent],
  steps: [steps],
  unknown: [unknown],
  success: [success],
  failure: [failure],
  stale: [stale, { ...unknown, id: "stale-unknown", stale_minutes: 75 }],
  many: Array.from({ length: 24 }, (_, i) => {
    const base = [percent, steps, unknown][i % 3] ?? percent;
    return { ...base, id: `many-${i}`, title: `${base.title} ${i + 1}` };
  }),
  long: [
    card("long-words", "Render the full product walkthrough with captions in twelve languages", {
      project: "a-project-folder-with-a-really-long-name-that-never-ends",
      step: "Compositing the third scene with the new background plates and title cards",
      progress: { kind: "steps", current: 1234, total: 5678 },
      eta_seconds: 4800,
    }),
    card("long-token", "W".repeat(200), {
      project: "x".repeat(120),
      step: "y".repeat(200),
      progress: { kind: "percent", value: 100 },
      eta_seconds: 7000,
    }),
    card("long-rtl", "תרגום הסרטון build-42 לעברית", {
      project: "مشروع",
      step: "معالجة الملف render.mp4",
      elapsed_ms: 37_334_000,
    }),
    card("long-html", '<img src=x onerror="alert(1)"> & <b>bold</b>', {
      state: "failed",
      message: `<script>alert(1)</script> ${"path/".repeat(60)}`,
    }),
  ],
};

function advance(task: Card): Card {
  if (task.state !== "running" || task.stale_minutes !== null) return task;
  const next = { ...task, elapsed_ms: task.elapsed_ms + TICK_MS };
  if (next.eta_seconds !== null) next.eta_seconds = Math.max(1, next.eta_seconds - 1);
  if (next.progress.kind === "percent") {
    next.progress = { kind: "percent", value: Math.min(100, next.progress.value + 0.8) };
  }
  if (next.progress.kind === "steps" && (next.elapsed_ms / TICK_MS) % 3 === 0) {
    const { current, total } = next.progress;
    next.progress = { kind: "steps", current: Math.min(total, current + 1), total };
  }
  return next;
}

/**
 * `?scene=mixed&compact=1&anchor=top&theme=dark&desktop=dark`, plus `still=1` for screenshots.
 * `window.mock` pushes any snapshot from the console.
 */
export function createMockBridge(): Bridge {
  const query = new URLSearchParams(window.location.search);
  const compact = query.get("compact") === "1";
  const anchor: Anchor = query.get("anchor") === "top" ? "top" : "bottom";
  const html = document.documentElement;
  const theme = query.get("theme");
  if (theme) html.dataset.theme = theme;
  html.dataset.anchor = anchor;
  html.dataset.desktop = query.get("desktop") ?? theme ?? "light";

  const root = document.getElementById("root");
  if (root) root.style.width = `min(100vw, ${compact ? 300 : 340}px)`;

  let tasks = scenes[query.get("scene") ?? "mixed"] ?? [];
  let send: (snapshot: Snapshot) => void = () => undefined;
  const push = (next: Card[]) => {
    tasks = next;
    send({ compact, anchor, tasks });
  };

  Object.assign(window, { mock: { push, scenes, heights: [] as number[], drags: 0 } });
  const log = (window as unknown as { mock: { heights: number[]; drags: number } }).mock;

  return {
    subscribe(onSnapshot) {
      send = onSnapshot;
      push(tasks);
      if (query.get("still") !== "1") {
        window.setInterval(() => {
          push(tasks.map(advance));
        }, TICK_MS);
      }
      return Promise.resolve();
    },
    hideCard(id) {
      push(tasks.filter((task) => task.id !== id));
      return Promise.resolve();
    },
    setPanelHeight(height) {
      log.heights.push(height);
      if (root) root.style.height = `min(100vh, ${height}px)`;
      return Promise.resolve();
    },
    startDrag() {
      log.drags += 1;
      return Promise.resolve();
    },
  };
}
