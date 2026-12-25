import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Saved } from "./connections";
import { mockScan } from "./mock";
import { mockKeys } from "./mockKeys";

/** Order of `KeyNode.types`, the same as the engine's `TYPES`. */
export const TYPES = ["string", "hash", "json", "set", "zset", "list", "stream", "other"] as const;

/** One key prefix. Numbers are estimates until the scan is done. */
export interface KeyNode {
  name: string;
  keys: number;
  bytes: number;
  types: number[];
  /** Keys that never expire, expire within an hour, within a day, later. */
  ttl: number[];
  /** Keys used within an hour, a day, 30 days, longer ago. */
  idle: number[];
  examples: string[];
  /** A few keys of each group, in the order of `types`, `ttl` and `idle`. */
  picks?: { types: string[][]; ttl: string[][]; idle: string[][] };
  children: KeyNode[];
}

/** Keys of one group, as `Group` in groups.ts: a place in `types`, `ttl` or `idle`. */
export interface KeyFilter {
  mode: "types" | "ttl" | "idle";
  index: number;
}

/** Valkey is the open-source fork of Redis. The engine tells them apart. */
export type RedisServer = "Redis" | "Valkey";

export interface Snapshot {
  server: RedisServer;
  /** The server's own version. */
  version: string;
  /** null when the server doesn't say, as on ElastiCache Serverless. */
  usedMemory: number | null;
  /** How key sizes were found. "none": every size is 0. */
  sizes: "measured" | "estimated" | "none";
  totalKeys: number;
  scanned: number;
  elapsedMs: number;
  done: boolean;
  missing: string[];
  root: KeyNode;
}

export type Environment = "Local" | "Staging" | "Production";

export type Engine = "redis" | "postgres" | "sqlserver";

export interface Connection {
  engine: Engine;
  name: string;
  detail: string;
  /** What the engine opens: an address, or `saved:` and an id. */
  url: string;
  env: Environment;
  /** Set when the user saved it, so it can be edited. */
  saved?: Saved;
}

/** An open connection. `name` is host, port and database. */
export interface Server {
  id: number;
  name: string;
}

export interface Row {
  id: string;
  value: string;
  locked: string | null;
}

export interface KeyView {
  key: string;
  kind: string;
  ttl: number | null;
  bytes: number | null;
  length: number;
  truncated: boolean;
  big: boolean;
  rows: Row[];
  stream: { entries: { id: string; fields: [string, string][] }[]; groups: { name: string; consumers: number; pending: number; lag: number | null }[] } | null;
}

export interface Change {
  id: string;
  was: string | null;
  now: string | null;
}

export interface Version {
  id: number;
  at: number;
  by: string;
  changes: number;
  gone: boolean;
  canRestore: boolean;
}

export interface Found {
  keys: { key: string; kind: string }[];
  next: string | null;
}

/** What the Keys screen needs. The engine and the mock both provide it. */
export interface KeysApi {
  connect(url: string, readOnly: boolean): Promise<Server>;
  disconnect(id: number): Promise<void>;
  setReadOnly(id: number, on: boolean): Promise<void>;
  /** `filter` keeps only the keys of one group. */
  find(id: number, text: string, from: string | null, filter?: KeyFilter | null): Promise<Found>;
  read(id: number, key: string): Promise<KeyView | null>;
  edit(id: number, key: string, changes: Change[]): Promise<KeyView | null>;
  remove(id: number, key: string): Promise<void>;
  setExpiry(id: number, key: string, seconds: number | null): Promise<KeyView | null>;
  history(id: number, key: string): Promise<{ versions: Version[]; watching: boolean }>;
  version(id: number, key: string, version: number): Promise<KeyView | null>;
  restore(id: number, key: string, version: number): Promise<KeyView | null>;
  watch(id: number, key: string, on: boolean): Promise<void>;
  clearHistory(id: number, key: string): Promise<void>;
  /** Calls back when a watched key changed. Returns a function that stops it. */
  onChange(callback: (server: string, key: string) => void): () => void;
}

const engine: KeysApi = {
  connect: (url, readOnly) => invoke("connect", { url, readOnly }),
  disconnect: (id) => invoke("disconnect", { id }),
  setReadOnly: (id, on) => invoke("set_read_only", { id, on }),
  find: (id, text, from, filter) => invoke("find_keys", { id, text, from, filter: filter ?? null }),
  read: (id, key) => invoke("read_key", { id, key }),
  edit: (id, key, changes) => invoke("edit_key", { id, key, changes }),
  remove: (id, key) => invoke("delete_key", { id, key }),
  setExpiry: (id, key, seconds) => invoke("set_expiry", { id, key, seconds }),
  history: (id, key) => invoke("history", { id, key }),
  version: (id, key, version) => invoke("version", { id, key, version }),
  restore: (id, key, version) => invoke("restore", { id, key, version }),
  watch: (id, key, on) => invoke("watch", { id, key, on }),
  clearHistory: (id, key) => invoke("clear_history", { id, key }),
  onChange(callback) {
    const stop = listen<{ server: string; key: string }>("key-changed", (e) => callback(e.payload.server, e.payload.key));
    return () => void stop.then((f) => f());
  },
};

/** In a plain browser (`npm run dev`) there is no engine, so the data is made up. */
export const usesMock = !isTauri();
export const keysApi: KeysApi = usesMock ? mockKeys() : engine;

/** The servers from `npm run db:up`. Release builds don't list them. */
export const localServers: Connection[] = usesMock
  ? [
      { engine: "redis", name: "mock", detail: "Made-up data, no server", url: "mock:local", env: "Local" },
      { engine: "redis", name: "mock-prod", detail: "Made-up data, production", url: "mock:prod", env: "Production" },
      { engine: "postgres", name: "mock-orders", detail: "Made-up tables, no server", url: "mock:orders", env: "Local" },
      { engine: "postgres", name: "mock-orders-prod", detail: "Made-up tables, production", url: "mock:orders-prod", env: "Production" },
      { engine: "sqlserver", name: "mock-billing", detail: "Made-up tables, SQL Server", url: "mock:billing", env: "Local" },
    ]
  : import.meta.env.DEV
    ? [
        { engine: "redis", name: "local-shop", detail: "Test server, 50K keys", url: "redis://127.0.0.1:16379/0", env: "Local" },
        { engine: "redis", name: "local-big", detail: "Test server, 5M keys", url: "redis://127.0.0.1:16379/1", env: "Local" },
        { engine: "postgres", name: "local-orders", detail: "Test server, PostgreSQL", url: "postgres://nova:nova-dev@127.0.0.1:15432/shop", env: "Local" },
        { engine: "sqlserver", name: "local-billing", detail: "Test server, SQL Server", url: "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true", env: "Local" },
      ]
    : [];

// From the clock, so a reloaded page still counts past its earlier scans:
// the engine ignores numbers lower than the last one it saw.
let scans = Date.now();

/** Scan a Redis database. A new scan ends the one before it, so the returned
 *  function only has to stop listening. */
export function scanMap(url: string, onSnapshot: (s: Snapshot) => void, onError: (message: string) => void): () => void {
  if (usesMock) return mockScan(onSnapshot);
  let live = true;
  const channel = new Channel<Snapshot>();
  channel.onmessage = (s) => live && onSnapshot(s);
  invoke("map_start", { id: ++scans, url, onSnapshot: channel }).catch((e) => live && onError(String(e)));
  return () => {
    live = false;
  };
}
