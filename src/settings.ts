import { invoke } from "@tauri-apps/api/core";
import { usesMock } from "./api";

export interface Settings {
  /** Seconds a query may run. The engine enforces it. */
  queryLimit: number;
}

let made: Settings = { queryLimit: 60 };
export const settingsApi: { get(): Promise<Settings>; save(s: Settings): Promise<Settings> } = usesMock
  ? { get: async () => made, save: async (s) => (made = s) }
  : { get: () => invoke("settings"), save: (settings) => invoke("save_settings", { settings }) };
