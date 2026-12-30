import { readFileSync } from "node:fs";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { EXIT_MS } from "../src/components/JobCard";
import type { Anchor, Bridge, Card } from "../src/lib/types";
import { makeCard } from "./helpers";

function setup(tasks: Card[], compact = false, anchor: Anchor = "bottom") {
  const bridge = {
    subscribe: vi.fn<Bridge["subscribe"]>(() => Promise.resolve()),
    hideCard: vi.fn<Bridge["hideCard"]>(() => Promise.resolve()),
    setPanelHeight: vi.fn<Bridge["setPanelHeight"]>(() => Promise.resolve()),
    startDrag: vi.fn<Bridge["startDrag"]>(() => Promise.resolve()),
  };
  const view = render(<App snapshot={{ compact, anchor, tasks }} bridge={bridge} />);
  return {
    bridge,
    push: (next: Card[], edge = anchor) => {
      view.rerender(<App snapshot={{ compact, anchor: edge, tasks: next }} bridge={bridge} />);
    },
  };
}

const card = () => screen.getByRole("article");
const bar = () => screen.getByRole("progressbar");

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("card states", () => {
  it("shows a percentage with the remaining time", () => {
    setup([makeCard({ eta_seconds: 118 })]);
    expect(card()).toHaveTextContent("Render intro video");
    expect(card()).toHaveTextContent("Claude Code · studio-site");
    expect(card()).toHaveTextContent("42%");
    expect(card()).toHaveTextContent("Encoding frames");
    expect(card()).toHaveTextContent("About 2 min left");
    expect(bar()).toHaveAttribute("aria-valuenow", "42");
    expect(bar()).toHaveAccessibleName("Render intro video");
    expect(bar().firstElementChild).toHaveStyle({ transform: "translateX(-58.00%)" });
  });

  it("shows steps", () => {
    setup([makeCard({ source: "codex", progress: { kind: "steps", current: 3, total: 15 } })]);
    expect(card()).toHaveTextContent("3/15");
    expect(card()).toHaveTextContent("Codex");
    expect(card()).not.toHaveTextContent("left");
    expect(card()).toHaveTextContent("2:14 elapsed");
    expect(bar()).toHaveAttribute("aria-valuenow", "3");
    expect(bar()).toHaveAttribute("aria-valuemax", "15");
    expect(bar()).toHaveAttribute("aria-valuetext", "3 of 15");
  });

  it("shows the elapsed time and no value when the progress is unknown", () => {
    setup([makeCard({ progress: { kind: "unknown" } })]);
    expect(card()).toHaveTextContent("2:14");
    expect(card()).not.toHaveTextContent("%");
    expect(bar()).not.toHaveAttribute("aria-valuenow");
  });

  it("shows success", () => {
    setup([makeCard({ state: "succeeded" })]);
    expect(card()).toHaveTextContent("Done");
    expect(card()).toHaveTextContent("in 2:14");
    expect(bar()).toHaveAttribute("aria-valuenow", "100");
  });

  it("shows a failure with its message", () => {
    setup([makeCard({ state: "failed", message: "Exit code 1" })]);
    expect(card()).toHaveTextContent("Failed");
    expect(card()).toHaveTextContent("Exit code 1");
    expect(screen.queryByRole("progressbar")).toBeNull();
  });

  it("shows a stale job instead of the remaining time", () => {
    setup([makeCard({ stale_minutes: 10, eta_seconds: 40 })]);
    expect(card()).toHaveTextContent("No update for 10m");
    expect(card()).not.toHaveTextContent("40 s left");
  });

  it("shows only the essentials in compact mode", () => {
    setup([makeCard({ eta_seconds: 118 })], true);
    expect(card()).toHaveTextContent("Render intro video");
    expect(card()).toHaveTextContent("42%");
    expect(card()).toHaveTextContent("2 min left");
    expect(card()).not.toHaveTextContent("studio-site");
    expect(card()).not.toHaveTextContent("Encoding frames");
  });

  it("never reads text as HTML", () => {
    const evil = '<img src=x onerror="alert(1)">';
    setup([makeCard({ title: evil, project: evil, state: "failed", message: evil })]);
    expect(screen.getAllByText(evil).length).toBeGreaterThanOrEqual(3);
    expect(document.querySelector("img")).toBeNull();
  });
});

describe("hide and drag", () => {
  it("hides a card with the mouse and does not start a drag", async () => {
    const { bridge } = setup([makeCard()]);
    const button = screen.getByRole("button", { name: "Hide Render intro video" });
    expect(button).toHaveAttribute("title", "Hides this card. The job keeps running.");
    await userEvent.click(button);
    expect(bridge.hideCard).toHaveBeenCalledExactlyOnceWith("a");
    expect(bridge.startDrag).not.toHaveBeenCalled();
  });

  it("hides with the keyboard and moves the focus to the next card", async () => {
    const { bridge } = setup([makeCard(), makeCard({ id: "b", title: "Second" })]);
    await userEvent.tab();
    await userEvent.keyboard("{Enter}");
    expect(bridge.hideCard).toHaveBeenCalledExactlyOnceWith("a");
    expect(screen.getByRole("button", { name: "Hide Second" })).toHaveFocus();
  });

  it("starts a drag only with the primary button", () => {
    const { bridge } = setup([makeCard()]);
    const title = within(card()).getByText("Render intro video");
    fireEvent.pointerDown(title, { button: 2, isPrimary: true });
    expect(bridge.startDrag).not.toHaveBeenCalled();
    fireEvent.pointerDown(title, { button: 0, isPrimary: true });
    expect(bridge.startDrag).toHaveBeenCalledOnce();
  });
});

describe("list", () => {
  it("keeps a removed card, inert, until its exit ends", () => {
    vi.useFakeTimers();
    const { push } = setup([makeCard(), makeCard({ id: "b", title: "Second" })]);
    push([makeCard({ id: "b", title: "Second" })]);
    const items = document.querySelectorAll("li");
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveAttribute("inert");
    act(() => {
      vi.advanceTimersByTime(EXIT_MS);
    });
    expect(document.querySelectorAll("li")).toHaveLength(1);
    expect(screen.getByRole("list", { name: "Jobs" })).toHaveTextContent("Second");
  });

  it("sends the height only on a change, and shrinks after the exit", () => {
    vi.useFakeTimers();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      return new DOMRect(0, 0, 340, this.querySelectorAll("li").length * 100.4);
    });
    const { bridge, push } = setup([makeCard()]);
    push([makeCard({ progress: { kind: "percent", value: 43 } })]);
    expect(bridge.setPanelHeight.mock.calls).toEqual([[101]]);
    push([]);
    expect(bridge.setPanelHeight).toHaveBeenCalledOnce();
    act(() => {
      vi.advanceTimersByTime(EXIT_MS);
    });
    expect(bridge.setPanelHeight.mock.calls).toEqual([[101], [0]]);
  });

  it("announces start, success and failure, but not progress", () => {
    const { push } = setup([makeCard()]);
    const live = screen.getByRole("status");
    expect(live).toHaveTextContent("Started: Render intro video");
    push([makeCard({ progress: { kind: "percent", value: 43 } })]);
    expect(live.children).toHaveLength(1);
    push([makeCard({ state: "succeeded" })]);
    expect(live.lastElementChild).toHaveTextContent("Done: Render intro video");
    push([makeCard({ id: "b", title: "Deploy", state: "failed", message: "Exit code 1" })]);
    expect(live.lastElementChild).toHaveTextContent("Failed: Deploy. Exit code 1");
  });

  it("does not announce a job again after the panel was hidden", () => {
    const { push } = setup([makeCard()]);
    const live = screen.getByRole("status");
    push([]);
    push([makeCard()]);
    expect(live.children).toHaveLength(1);
    push([]);
    push([makeCard({ state: "failed" }), makeCard({ id: "b", title: "Deploy" })]);
    expect([...live.children].map((p) => p.textContent)).toEqual([
      "Started: Render intro video",
      "Failed: Render intro video",
      "Started: Deploy",
    ]);
  });

  it("puts the cards at the edge that stays in place", () => {
    const { push } = setup([makeCard()], false, "top");
    const viewport = document.querySelector(".viewport");
    expect(viewport).toHaveAttribute("data-anchor", "top");
    push([makeCard()], "bottom");
    expect(viewport).toHaveAttribute("data-anchor", "bottom");
  });

  it("stops animations while the window is hidden", () => {
    setup([makeCard()]);
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(document.querySelector(".panel")).toHaveAttribute("data-hidden");
  });
});

describe("cards that make room for a new one", () => {
  const cards = (ids: string) => ids.split("").map((id) => makeCard({ id, title: id }));

  function watch(reducedMotion = false) {
    const moves: string[] = [];
    vi.stubGlobal("matchMedia", () => ({ matches: reducedMotion }));
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(80);
    Element.prototype.animate = function (this: Element, frames) {
      const [from] = frames as Keyframe[];
      moves.push(`${this.querySelector(".title")?.textContent} ${String(from?.transform)}`);
      return {} as Animation;
    };
    return moves;
  }

  afterEach(() => {
    vi.unstubAllGlobals();
    Reflect.deleteProperty(Element.prototype, "animate");
  });

  it("glide down from their old place at the top edge", () => {
    const moves = watch();
    const { push } = setup(cards("ab"), false, "top");
    expect(moves).toEqual([]);
    push(cards("nab"));
    expect(moves).toEqual(["a translateY(-80px)", "b translateY(-80px)"]);
    push(cards("nab"));
    expect(moves).toHaveLength(2);
  });

  it("stay where they are at the bottom edge", () => {
    const moves = watch();
    const { push } = setup(cards("ab"));
    push(cards("nab"));
    expect(moves).toEqual([]);
    // A hidden card that comes back below them pushes them up.
    push(cards("nazyb"));
    expect(moves).toEqual(["a translateY(160px)", "n translateY(160px)"]);
  });

  it("do not move when a card leaves or the edge changes", () => {
    const moves = watch();
    const { push } = setup(cards("abc"), false, "top");
    push(cards("ac"));
    push(cards("ac"), "bottom");
    expect(moves).toEqual([]);
  });

  it("jump with reduced motion", () => {
    const moves = watch(true);
    const { push } = setup(cards("a"), false, "top");
    push(cards("na"));
    expect(moves).toEqual([]);
  });
});

describe("styles", () => {
  it("keeps the cards at the edge of the anchor", () => {
    const css = readFileSync("src/styles.css", "utf8");
    expect(css).toMatch(/\.viewport \{[^}]*justify-end/);
    expect(css).toMatch(/\.viewport\[data-anchor="top"\] \{[^}]*justify-start/);
  });

  // jsdom applies no media queries, so this guards the rules themselves.
  it("turns off every moving animation for reduced motion", () => {
    const css = readFileSync("src/styles.css", "utf8");
    const [normal = "", rest = ""] = css.split("@media (prefers-reduced-motion: reduce)");
    const reduced = rest.split("@media")[0] ?? "";
    const names = [...normal.matchAll(/animation: ([a-z-]+) /g)].map((match) => match[1]);
    expect(names).toEqual(["enter", "leave", "draw"]);
    for (const selector of [".item", ".item[data-exiting]", ".check", ".bar-fill", ".bar-runner"]) {
      expect(reduced).toContain(selector);
    }
    for (const name of names) expect(reduced).not.toMatch(new RegExp(`animation: ${name}\\b`));
    expect(reduced).toContain("repeating-linear-gradient");
  });
});
