import { createRoot } from "react-dom/client";
import { App } from "./App";
import { tauriBridge } from "./lib/tauriBridge";
import type { Bridge, Snapshot } from "./lib/types";
import "./styles.css";

async function loadBridge(): Promise<Bridge> {
  // Vite replaces DEV with false in a build, which removes the mock from the output.
  if (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window)) {
    const { createMockBridge } = await import("./dev/mockBridge");
    return createMockBridge();
  }
  return tauriBridge;
}

const container = document.getElementById("root");
if (!container) throw new Error("The #root element is missing.");
const root = createRoot(container);
const bridge = await loadBridge();

const render = (snapshot: Snapshot) => {
  root.render(<App snapshot={snapshot} bridge={bridge} />);
};
render({ compact: false, anchor: "bottom", tasks: [] });
await bridge.subscribe(render);
