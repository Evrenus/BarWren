import { render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BarRunner } from "../src/components/BarRunner";

let reduced = false;
let hidden = false;

const runner = (container: HTMLElement) => container.firstElementChild as HTMLElement;
const moves = (element: HTMLElement) => {
  const before = element.style.transform;
  vi.advanceTimersByTime(200);
  return element.style.transform !== before;
};

beforeEach(() => {
  reduced = false;
  hidden = false;
  vi.useFakeTimers();
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  vi.stubGlobal("matchMedia", () => ({
    get matches() {
      return reduced;
    },
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("BarRunner", () => {
  it("moves about 30 times a second and not at the rate of the screen", () => {
    const { container } = render(<BarRunner still={false} />);
    const positions = new Set<string>();
    for (let time = 0; time < 1000; time += 1) {
      vi.advanceTimersByTime(1);
      positions.add(runner(container).style.transform);
    }
    expect(positions.size).toBeGreaterThan(20);
    expect(positions.size).toBeLessThan(35);
  });

  it("stops in a hidden window and goes on afterwards", () => {
    const { container } = render(<BarRunner still={false} />);
    hidden = true;
    document.dispatchEvent(new Event("visibilitychange"));
    expect(moves(runner(container))).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
    hidden = false;
    document.dispatchEvent(new Event("visibilitychange"));
    expect(moves(runner(container))).toBe(true);
  });

  it("rests with reduced motion, in a stale card and after it is gone", () => {
    reduced = true;
    const first = render(<BarRunner still={false} />);
    expect(moves(runner(first.container))).toBe(false);
    first.unmount();
    reduced = false;
    const second = render(<BarRunner still />);
    expect(moves(runner(second.container))).toBe(false);
    second.rerender(<BarRunner still={false} />);
    expect(moves(runner(second.container))).toBe(true);
    second.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});
