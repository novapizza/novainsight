import type { Connection, Found } from "./api";
import { count } from "./format";
import type { SavedQuery } from "./queries";
import { mainSchema, took } from "./sql";
import type { Schema, Table } from "./sqlApi";

export type Kind = "Table" | "Key" | "Query" | "Command";

/** What opening something does. `connection` is left out when it doesn't matter. */
export type Target =
  | { to: "table"; connection: Connection; table: number }
  | { to: "query"; connection: Connection; sql: string; saved?: SavedQuery }
  | { to: "key"; connection: Connection; key: string }
  | { to: "map" | "doctor" | "connection"; connection: Connection }
  | { to: "add" | "settings" | "theme" };

export interface Item {
  id: string;
  kind: Kind;
  name: string;
  detail: string;
  target: Target;
  about?: string;
  facts?: [string, string][];
}

const ENGINES = { redis: "Redis", postgres: "PostgreSQL", sqlserver: "SQL Server" };

/** Tables read so far, by connection. Until the app closes. */
export const known = new Map<string, Schema>();

export function tableItems(c: Connection, schema: Schema): Item[] {
  return schema.tables.map((t) => ({
    id: `t ${c.url} ${t.id}`,
    kind: "Table",
    name: t.schema === mainSchema(c.engine) ? t.name : `${t.schema}.${t.name}`,
    detail: `${ENGINES[c.engine]}, ${c.name}, ${t.schema}`,
    target: { to: "table", connection: c, table: t.id },
  }));
}

export const keyItems = (c: Connection, page: Found): Item[] => page.keys.map((k) => ({ id: `k ${c.url} ${k.key}`, kind: "Key", name: k.key, detail: `Redis, ${c.name}`, target: { to: "key", connection: c, key: k.key } }));

export function commandItems(connections: Connection[]): Item[] {
  const each = connections.flatMap((c): Item[] => {
    const open: Item = { id: `o ${c.url}`, kind: "Command", name: `Open ${c.name}`, detail: `${ENGINES[c.engine]}, ${c.detail}`, about: c.env === "Production" ? "Production opens read only." : "Switch to this connection.", target: { to: "connection", connection: c } };
    if (c.engine !== "redis") return [{ id: `d ${c.url}`, kind: "Command", name: "Run a checkup", detail: c.name, about: "Look for indexes that do no work, long transactions and slow queries.", target: { to: "doctor", connection: c } }, open];
    return [
      { id: `m ${c.url}`, kind: "Command", name: "Show the memory map", detail: c.name, about: "See which prefixes use the memory.", target: { to: "map", connection: c } },
      { id: `d ${c.url}`, kind: "Command", name: "Run a checkup", detail: c.name, about: "Look for keys without expiry, slow commands and hot keys.", target: { to: "doctor", connection: c } },
      open,
    ];
  });
  return [
    ...each,
    { id: "add", kind: "Command", name: "Add a connection", detail: "NovaInsight", about: "Paste an address or a connection string to start.", target: { to: "add" } },
    { id: "settings", kind: "Command", name: "Open settings", detail: "NovaInsight", about: "Set how long a query may run.", target: { to: "settings" } },
    { id: "theme", kind: "Command", name: "Switch between dark and light", detail: "NovaInsight", about: "Changes the colours of the whole app.", target: { to: "theme" } },
  ];
}

interface Ran {
  url: string;
  sql: string;
  at: number;
  ms: number;
  rows: number;
}
const KEEP = 100;
let ran: Ran[] = [];
/** Queries that worked, newest first. Until the app closes. */
export function remember(url: string, sql: string, ms: number, rows: number) {
  // A huge script is no help in a list, and would only take memory.
  if (sql.length > 20_000) return;
  ran = [{ url, sql, at: Date.now(), ms, rows }, ...ran.filter((r) => r.url !== url || r.sql !== sql)].slice(0, KEEP);
}
const ABOUT = "Puts it in the editor. It doesn’t run until you say so.";
export const savedItems = (connections: Connection[], queries: SavedQuery[]): Item[] =>
  queries.flatMap((q): Item[] => {
    const c = connections.find((x) => x.url === q.connection);
    return c ? [{ id: `s ${q.id}`, kind: "Query", name: q.name, detail: `Saved by you, ${c.name}`, about: ABOUT, target: { to: "query", connection: c, sql: q.sql, saved: q } }] : [];
  });
/** What ran, without what's saved anyway. */
export const queryItems = (connections: Connection[], saved: SavedQuery[] = []): Item[] =>
  ran.flatMap((r, i): Item[] => {
    const c = connections.find((x) => x.url === r.url);
    if (!c || saved.some((q) => q.connection === r.url && q.sql === r.sql)) return [];
    return [{ id: `q ${i} ${r.at}`, kind: "Query", name: r.sql.replace(/\s+/g, " ").trim().slice(0, 200), detail: `Run at ${new Date(r.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}, ${c.name}`, about: ABOUT, facts: [["took", took(r.ms)], ["rows", count(r.rows)]], target: { to: "query", connection: c, sql: r.sql } }];
  });

/** How well a word fits, 0 is best. None when it doesn't. */
function fit(name: string, detail: string, word: string): number | null {
  const at = name.indexOf(word);
  if (at < 0) return detail.includes(word) ? 5 : null;
  if (at === 0) return name.length === word.length ? 0 : 1;
  if (!/[^a-z0-9]/.test(name[at - 1])) return 3;
  // `orders` is all there is to say for `dbo.orders`.
  return at + word.length === name.length ? 1 : 2;
}

const KINDS: Kind[] = ["Table", "Query", "Key", "Command"];
/** Items that have every word, best first. Between equals, the open connection wins. */
export function search(items: Item[], text: string, here: string | undefined): Item[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  const out: { item: Item; score: number }[] = [];
  for (const item of items) {
    const [name, detail] = [item.name.toLowerCase(), item.detail.toLowerCase()];
    // `Open shop-orders` shouldn't come before the tables in it.
    let score = item.kind === "Command" ? 3 : 0;
    for (const w of words) {
      // Redis found these, and it knows patterns.
      const f = fit(name, detail, w) ?? (item.kind === "Key" && /[*?]/.test(w) ? 4 : null);
      if (f === null) {
        score = -1;
        break;
      }
      score += f;
    }
    if (score < 0) continue;
    const c = "connection" in item.target ? item.target.connection.url : undefined;
    out.push({ item, score: score * 100 + (c === here ? 0 : 10) + KINDS.indexOf(item.kind) });
  }
  return out.sort((a, b) => a.score - b.score || a.item.name.length - b.item.name.length || (a.item.name < b.item.name ? -1 : 1)).map((o) => o.item);
}

const list = (names: string[]) => (names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0]);
/** What to say about a table before it's opened. */
export function preview(schema: Schema, t: Table): { about: string; facts: [string, string][] } {
  const name = (id: number) => schema.tables.find((x) => x.id === id)?.name ?? "?";
  const by = [...new Set(schema.links.filter((l) => l.to === t.id && l.from !== t.id).map((l) => name(l.from)))];
  const size = t.kind === "view" ? "A view." : t.rows === null ? "" : `${count(t.rows)} ${t.rows === 1 ? "row" : "rows"}.`;
  const used = by.length ? `Referenced by ${by.length > 4 ? `${by.slice(0, 3).join(", ")} and ${by.length - 3} more` : list(by)}.` : "";
  const facts = t.columns.slice(0, 10).map((c): [string, string] => {
    const link = schema.links.find((l) => l.from === t.id && l.fromColumns.includes(c.num));
    return [c.name, [c.type, ...(t.key.includes(c.num) ? ["primary key"] : []), ...(link ? [`to ${name(link.to)}`] : [])].join(", ")];
  });
  if (t.columns.length > 10) facts.push([`and ${t.columns.length - 10} more columns`, ""]);
  return { about: [size, used].filter(Boolean).join(" "), facts };
}
