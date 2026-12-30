import { useEffect, useRef } from "react";

const SWEEP_MS = 1800;
const FRAME_MS = 1000 / 30;

/** Slow at both ends, from outside the left edge to outside the right edge. */
function position(time: number): string {
  const share = (time % SWEEP_MS) / SWEEP_MS;
  const eased = (1 - Math.cos(Math.PI * share)) / 2;
  return `translateX(${(eased * 400 - 100).toFixed(1)}%)`;
}

/**
 * The moving part of a bar without a known value.
 *
 * A timer and not a CSS animation: that one runs at the rate of the screen, and at 300 Hz it takes
 * a quarter of a CPU core for as long as the job runs. The timer stops with a hidden window.
 */
export function BarRunner({ still }: { still: boolean }) {
  const runner = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const element = runner.current;
    if (still || !element) return;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    let timer: number | undefined;
    const move = () => {
      element.style.transform = position(performance.now());
    };
    const update = () => {
      window.clearInterval(timer);
      timer = undefined;
      if (reduced.matches) {
        element.style.transform = "";
      } else if (!document.hidden) {
        move();
        timer = window.setInterval(move, FRAME_MS);
      }
    };
    update();
    reduced.addEventListener("change", update);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.clearInterval(timer);
      reduced.removeEventListener("change", update);
      document.removeEventListener("visibilitychange", update);
      element.style.transform = "";
    };
  }, [still]);

  return <div ref={runner} className="bar-runner" />;
}
