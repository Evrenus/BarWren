import { Channel, invoke } from "@tauri-apps/api/core";
import type { Bridge, Snapshot } from "./types";

export const tauriBridge: Bridge = {
  subscribe(onSnapshot) {
    const channel = new Channel<Snapshot>();
    channel.onmessage = onSnapshot;
    return invoke("subscribe", { channel });
  },
  hideCard: (id) => invoke("hide_card", { id }),
  setPanelHeight: (height) => invoke("set_panel_height", { height }),
  startDrag: () => invoke("start_drag"),
};
