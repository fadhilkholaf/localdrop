import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface SharedFile {
  id: string;
  name: string;
  size: number;
}

export interface Adapter {
  address: string;
  name: string;
  description: string | null;
  kind: "wifi" | "ethernet" | "hotspot" | "other" | "virtual";
}

export interface Transfer {
  id: number;
  direction: "toPhone" | "toLaptop";
  name: string;
  size: number;
  done: number;
  bytesPerSecond: number;
  state: "active" | "completed" | "interrupted" | "cancelled" | "failed";
  error: string | null;
}

export interface Progress {
  transfers: Transfer[];
  phoneConnected: boolean;
}

/** The URL holds the session token: display it, never log it. */
export interface ShareLink {
  url: string;
  address: string;
  qrSvg: string;
}

export interface SaveFolder {
  path: string;
  /** Uploads are refused unless this is "ready". */
  status: "ready" | "checking" | "unavailable";
}

export interface AppView {
  appName: string;
  files: SharedFile[];
  saveFolder: SaveFolder | null;
  link: ShareLink | null;
  progress: Progress;
  /** Closing the window while sharing only hides it. */
  closesToTray: boolean;
}

interface Events {
  state: AppView;
  progress: Progress;
  dragging: boolean;
  rejected: string[];
  /** The window was hidden to the tray, or shown again. */
  visible: boolean;
}

export const api = {
  getState: () => invoke<AppView>("get_state"),
  listAdapters: () => invoke<Adapter[]>("list_adapters"),
  pickFiles: () => invoke<void>("pick_files"),
  removeFile: (id: string) => invoke<void>("remove_file", { id }),
  clearFiles: () => invoke<void>("clear_files"),
  pickSaveFolder: () => invoke<void>("pick_save_folder"),
  clearSaveFolder: () => invoke<void>("clear_save_folder"),
  startSharing: (address: string, chosen: boolean) => invoke<void>("start_sharing", { address, chosen }),
  stopSharing: () => invoke<void>("stop_sharing"),
};

/** Subscribes until the returned function is called. */
export function subscribe<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void) {
  const ready = listen<Events[K]>(event, (e) => handler(e.payload));
  return { ready, stop: () => void ready.then((unlisten) => unlisten()) };
}
