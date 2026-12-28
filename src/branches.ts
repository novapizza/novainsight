// The sidebar's tree of a SQL connection: databases, their schemas, and the
// tables inside. Only what's open is drawn, so a database with thousands of
// tables costs nothing until someone looks into a schema.
import type { Engine } from "./api";
import { mainSchema } from "./sql";
import type { DatabaseName, Schema, Table } from "./sqlApi";

/** One schema in the tree. */
export interface Branch {
  name: string;
  system: boolean;
  /** null while they haven't been read, which only happens to the server's own schemas. */
  tables: Table[] | null;
}

/** What was read of a schema that `Schema.tables` leaves out. */
export type Read = Table[] | "reading" | { failed: string };

/** The database each connection's address leads to, once it's been opened. */
export const firstDatabase = new Map<string, string>();

const byName = (a: { name: string }, b: { name: string }) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
/** Tables before views, each by name. */
const inOrder = (tables: Table[]) => [...tables].sort((a, b) => Number(a.kind === "view") - Number(b.kind === "view") || byName(a, b));

/** The schemas in the order they're shown: the usual one, the others by name,
 *  then the server's own. A schema without tables is one too. */
export function branches(schema: Schema, engine: Engine, read: Record<string, Read> = {}): Branch[] {
  const tables = new Map<string, Table[]>();
  for (const t of schema.tables) tables.set(t.schema, [...(tables.get(t.schema) ?? []), t]);
  // An engine that names no schemas still has those of its tables.
  const named = new Map(schema.schemas?.map((s) => [s.name, s.system]));
  for (const name of tables.keys()) if (!named.has(name)) named.set(name, false);
  const main = mainSchema(engine);
  return [...named]
    .map(([name, system]): Branch => {
      const lazy = read[name];
      return { name, system, tables: Array.isArray(lazy) ? inOrder(lazy) : tables.has(name) || !system ? inOrder(tables.get(name) ?? []) : null };
    })
    .sort((a, b) => Number(a.system) - Number(b.system) || Number(b.name === main) - Number(a.name === main) || byName(a, b));
}

export const schemaNode = (name: string) => `s ${name}`;
export const tableNode = (t: Table) => `t ${t.id}`;
/** The open database's own row. */
export const DATABASE_NODE = "d";
/** The row that shows the databases after the first few. */
export const MORE_NODE = "more";

/** What's open before the user chose: the one schema with tables, when there is
 *  only one. With several, the list of schemas is the better start. */
export function opensFirst(list: Branch[]): string[] {
  const full = list.filter((b) => !b.system && b.tables?.length);
  return [DATABASE_NODE, ...(full.length === 1 ? [schemaNode(full[0].name)] : [])];
}

/** The databases of each connection's server, as it last told them. Until the app closes. */
export const databasesOf = new Map<string, DatabaseName[]>();

/** The server's databases as the tree lists them: by name, the server's own
 *  last. The open one keeps its place, so the list doesn't move when another
 *  is opened. `list` is null until the server has told. */
export function databaseRows(list: DatabaseName[] | null, current: string): DatabaseName[] {
  const all = list?.some((d) => d.name === current) ? list : [{ name: current, current: true, open: true, system: false }, ...(list ?? [])];
  return all
    .map((d) => ({ ...d, current: d.name === current }))
    .sort((a, b) => Number(a.system) - Number(b.system) || byName(a, b));
}

/** Which rows are open, kept for each database of each connection. */
export const opened = {
  key: (url: string, database: string) => `tree ${url} ${database}`,
  get(url: string, database: string): string[] | null {
    try {
      const kept: unknown = JSON.parse(localStorage.getItem(opened.key(url, database)) ?? "null");
      return Array.isArray(kept) ? kept.filter((k) => typeof k === "string") : null;
    } catch {
      return null;
    }
  },
  set(url: string, database: string, open: Iterable<string>) {
    try {
      // The columns of a table are a glance, not a place to come back to.
      localStorage.setItem(opened.key(url, database), JSON.stringify([...open].filter((k) => !k.startsWith("t "))));
    } catch {
      // A full or closed store only means the tree starts folded next time.
    }
  },
};

/** Whether a connection lists all of its server's databases, and not only the first few. */
export const allDatabases = {
  get: (url: string) => {
    try {
      return localStorage.getItem(`databases ${url}`) === "all";
    } catch {
      return false;
    }
  },
  set(url: string, all: boolean) {
    try {
      if (all) localStorage.setItem(`databases ${url}`, "all");
      else localStorage.removeItem(`databases ${url}`);
    } catch {
      // Then it starts with the first few next time.
    }
  },
};

/** What marks a column: part of the primary key, or pointing at another table. */
export function columnMark(schema: Schema, t: Table, num: number): "key" | "link" | null {
  if (t.key.includes(num)) return "key";
  return schema.links.some((l) => l.from === t.id && l.fromColumns.includes(num)) ? "link" : null;
}
