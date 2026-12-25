import { invoke } from "@tauri-apps/api/core";
import { type Connection, type Engine, type Environment, usesMock } from "./api";

/** A saved connection as the engine tells it. The password stays in the keychain. */
export interface Saved {
  id: string;
  name: string;
  address: string;
  env: Environment;
  hasPassword: boolean;
}

export interface Entry {
  id: string | null;
  name: string;
  address: string;
  env: Environment;
  /** null keeps the password there is, an empty one removes it. */
  password: string | null;
}

interface ConnectionsApi {
  list(): Promise<Saved[]>;
  save(entry: Entry): Promise<Saved>;
  remove(id: string): Promise<void>;
  /** Where history goes, and what the user should know about it. */
  history(): Promise<{ inMemory: boolean; note: string | null }>;
}

const engine: ConnectionsApi = {
  list: () => invoke("connections"),
  save: (entry) => invoke("save_connection", { entry }),
  remove: (id) => invoke("delete_connection", { id }),
  history: () => invoke("history_kept"),
};

function mock(): ConnectionsApi {
  let list: Saved[] = [];
  return {
    list: async () => list,
    async save(e) {
      if (!/^(rediss?|postgres(ql)?|sqlserver|mssql):\/\/./.test(e.address)) throw "Enter an address like redis://host:6379/0, postgres://user@host/database or sqlserver://user@host/database";
      const old = list.find((c) => c.id === e.id);
      const saved = { id: old?.id ?? String(Date.now()), name: e.name || hostOf(e.address), address: e.address.replace(/:[^:@/]*@/, "@"), env: e.env, hasPassword: e.password === null ? !!old?.hasPassword : e.password !== "" };
      list = old ? list.map((c) => (c === old ? saved : c)) : [...list, saved];
      return saved;
    },
    async remove(id) {
      list = list.filter((c) => c.id !== id);
    },
    history: async () => ({ inMemory: true, note: null }),
  };
}

export const connectionsApi = usesMock ? mock() : engine;

/** Host, port and database, without who signs in. */
export function hostOf(address: string): string {
  try {
    const u = new URL(address);
    return u.host + (u.pathname.length > 1 ? u.pathname : "") || address;
  } catch {
    return address;
  }
}

/** Anything that isn't this computer counts as production until told otherwise. */
export function guessEnv(address: string): Environment {
  // Server=host\instance,port;Database=…
  const server = /(?:^|;)\s*(?:server|data source)\s*=\s*(?:tcp:)?([^;,\\]*)/i.exec(address)?.[1].trim();
  if (server) return ["localhost", "127.0.0.1", ".", "(local)"].includes(server.toLowerCase()) ? "Local" : "Production";
  try {
    return ["localhost", "127.0.0.1", "[::1]"].includes(new URL(address.trim()).hostname) ? "Local" : "Production";
  } catch {
    return "Production";
  }
}

export const engineOf = (address: string): Engine => {
  if (/^postgres(ql)?:/i.test(address.trim())) return "postgres";
  return /^(sqlserver|mssql):|(^|;)\s*(server|data source)\s*=/i.test(address.trim()) ? "sqlserver" : "redis";
};

export const asConnection = (saved: Saved): Connection => ({ engine: engineOf(saved.address), name: saved.name, detail: `${saved.env}, ${hostOf(saved.address)}`, url: `saved:${saved.id}`, env: saved.env, saved });
