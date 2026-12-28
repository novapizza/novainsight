import { invoke } from "@tauri-apps/api/core";
import { type Connection, type Engine, type Environment, localServers, usesMock } from "./api";

/** A saved connection as the engine tells it. The password stays in the keychain. */
export interface Saved {
  id: string;
  name: string;
  address: string;
  env: Environment;
  hasPassword: boolean;
}

/** A connection from `dev/connections.local.json`, which only builds for
 *  development read. The password in its address stays with the engine. */
export interface Own {
  /** What the engine opens: `own:` and the name. */
  url: string;
  name: string;
  address: string;
  env: Environment;
}

export interface Entry {
  id: string | null;
  name: string;
  address: string;
  env: Environment;
  /** null keeps the password there is, an empty one removes it. */
  password: string | null;
}

/** Told by the engine, which is what connects. */
export interface Safety {
  /** Every host in the address is this computer. */
  local: boolean;
  way: "open" | "maybe" | "unchecked" | "checked";
}

/** What a server said when it was asked. */
export interface Reached {
  /** The server and its version, like `PostgreSQL 17.2`. */
  server: string;
  ms: number;
}

interface ConnectionsApi {
  /** null while the address isn't one yet. */
  safety(address: string): Promise<Safety | null>;
  list(): Promise<Saved[]>;
  /** The developer's own, from a file. None in a release build. */
  own(): Promise<Own[]>;
  /** Signs in to the server of a connection and leaves again. Rejects with why it can't. */
  status(url: string): Promise<Reached>;
  save(entry: Entry): Promise<Saved>;
  remove(id: string): Promise<void>;
  /** A certificate file's full path, null when none is picked. */
  pickCertificate(): Promise<string | null>;
  /** Where history goes, and what the user should know about it. */
  history(): Promise<{ inMemory: boolean; note: string | null }>;
}

const engine: ConnectionsApi = {
  safety: (address) => invoke("address_safety", { address }),
  list: () => invoke("connections"),
  own: () => invoke("own_connections"),
  status: (url) => invoke("connection_status", { url }),
  save: (entry) => invoke("save_connection", { entry }),
  remove: (id) => invoke("delete_connection", { id }),
  pickCertificate: () => invoke("pick_certificate"),
  history: () => invoke("history_kept"),
};

function mock(): ConnectionsApi {
  let list: Saved[] = [];
  return {
    safety: async (address) => ({ local: /localhost|127\.0\.0\.1/.test(address), way: address.startsWith("redis:") ? "open" : "checked" }),
    list: async () => list,
    own: async () => [],
    async status(url) {
      await new Promise((r) => setTimeout(r, 600));
      const address = list.find((c) => `saved:${c.id}` === url)?.address ?? url;
      // A host with "down" in it shows what a server that doesn't answer looks like.
      if (address.includes("down")) throw "The server didn’t answer in time.";
      const engine = localServers.find((c) => c.url === url)?.engine ?? engineOf(address);
      return { server: { redis: "Redis 8.2.1", postgres: "PostgreSQL 17.2", sqlserver: "SQL Server 16.0.4135.4" }[engine], ms: 12 };
    },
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
    pickCertificate: async () => "/Users/you/certs/ap-southeast-1-bundle.pem",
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

export const engineOf = (address: string): Engine => {
  if (/^postgres(ql)?:/i.test(address.trim())) return "postgres";
  return /^(sqlserver|mssql):|(^|;)\s*(server|data source)\s*=/i.test(address.trim()) ? "sqlserver" : "redis";
};

/** What to tell about the way to a server. `weak` when others on the way could
 *  read along or pose as the server. With `fields`, the dialog has a field for
 *  the certificate, so it isn't sent to the address for one. */
export function safetyText(engine: Engine, { local, way }: Safety, fields = false): { text: string; weak: boolean } {
  switch (way) {
    case "open": {
      const how = { redis: "Use rediss:// for TLS.", postgres: "Leave out sslmode for TLS.", sqlserver: "Leave out encrypt for TLS." }[engine];
      return { text: `${local ? "Not encrypted, which is fine on this computer." : "Not encrypted: others on the network could read along."} ${how}`, weak: !local };
    }
    case "maybe":
      return { text: local ? "Encrypted if the server can." : "Only encrypted if the server offers it. Leave out sslmode to insist.", weak: !local };
    case "unchecked":
      return { text: "Encrypted, but nobody checks that it’s the right server.", weak: !local };
    case "checked":
      if (fields) return { text: engine === "sqlserver" ? "Encrypted and checked. Without a user, it signs in with Windows." : "Encrypted and checked.", weak: false };
      return { text: engine === "sqlserver" ? "Encrypted and checked. For a certificate of its own, add ?serverCertificate= and its path. Without a user, it signs in with Windows." : "Encrypted and checked. For an authority of your own, add ?sslrootcert= and the path of its certificate.", weak: false };
  }
}

export const asConnection = (saved: Saved): Connection => ({ engine: engineOf(saved.address), name: saved.name, detail: `${saved.env}, ${hostOf(saved.address)}`, url: `saved:${saved.id}`, env: saved.env, saved });
/** One from the developer's file. It has no `saved`, so the file is where it's edited. */
export const ownConnection = (own: Own): Connection => ({ engine: engineOf(own.address), name: own.name, detail: `${own.env}, ${hostOf(own.address)}`, url: own.url, env: own.env });
