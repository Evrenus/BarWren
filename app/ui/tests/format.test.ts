import { describe, expect, it } from "vitest";
import {
  formatElapsed,
  formatEta,
  formatStale,
  progressFraction,
  progressValue,
} from "../src/lib/format";
import { textScale } from "../src/lib/usePanelHeight";
import { makeCard } from "./helpers";

describe("formatElapsed", () => {
  it.each([
    [0, "0:00"],
    [-5, "0:00"],
    [9_999, "0:09"],
    [134_000, "2:14"],
    [3_599_999, "59:59"],
    [3_734_000, "1:02:14"],
  ])("%i ms is %s", (ms, text) => {
    expect(formatElapsed(ms)).toBe(text);
  });
});

describe("formatEta", () => {
  it.each([
    [0, "1 s left"],
    [40, "40 s left"],
    [59.2, "About 1 min left"],
    [118, "About 2 min left"],
    [3_590, "About 1 h left"],
    [4_800, "About 1 h 20 min left"],
  ])("%d s is %s", (seconds, text) => {
    expect(formatEta(seconds)).toBe(text);
  });

  it("has a short form for the compact line", () => {
    expect(formatEta(118, true)).toBe("2 min left");
  });
});

describe("formatStale", () => {
  it.each([
    [10, "No update for 10m"],
    [60, "No update for 1h"],
    [75, "No update for 1h 15m"],
  ])("%i min is %s", (minutes, text) => {
    expect(formatStale(minutes)).toBe(text);
  });
});

describe("progress", () => {
  it("rounds down, so that 100% is never too early", () => {
    const card = makeCard({ progress: { kind: "percent", value: 99.9 } });
    expect(progressValue(card)).toEqual({ main: "99", unit: "%", reserve: "100%" });
  });

  it("limits values that are out of range", () => {
    expect(progressFraction({ kind: "percent", value: 140 })).toBe(1);
    expect(progressFraction({ kind: "percent", value: -3 })).toBe(0);
    expect(progressFraction({ kind: "steps", current: 20, total: 15 })).toBe(1);
  });

  it("has no fraction when it is unknown or has no steps", () => {
    expect(progressFraction({ kind: "unknown" })).toBeNull();
    expect(progressFraction({ kind: "steps", current: 0, total: 0 })).toBeNull();
  });

  it("reserves the width of the widest value", () => {
    const steps = makeCard({ progress: { kind: "steps", current: 3, total: 15 } });
    expect(progressValue(steps).reserve).toBe("15/15");
    const unknown = makeCard({ progress: { kind: "unknown" } });
    expect(progressValue(unknown)).toEqual({ main: "2:14", unit: "", reserve: "00:00" });
  });
});

describe("textScale", () => {
  it("finds the zoom that Windows text scaling adds", () => {
    expect(textScale(340, 340)).toBe(1);
    expect(textScale(300, 200)).toBe(1.5);
    expect(textScale(340, 1200)).toBe(1);
    expect(textScale(340, 0)).toBe(1);
  });
});
