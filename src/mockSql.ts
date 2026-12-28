// Real plans, of a join on each kind of server.
import sqlServerPlan from "./planSamples/ms-join.xml?raw";
import postgresPlan from "./planSamples/pg-verbose.json?raw";
import type { Column, DatabaseName, Namespace, Outcome, Row, Schema, SqlApi, SqlError, Table } from "./sqlApi";

const table = (id: number, name: string, rows: number | null, columns: [string, string][], key = [1], schema = "public", kind: Table["kind"] = "table"): Table => ({ id, schema, name, kind, rows, key, columns: columns.map(([n, type], i) => ({ num: i + 1, name: n, type })) });
const OWN: Namespace[] = [{ name: "information_schema", system: true }, { name: "pg_catalog", system: true }];
export const mockSchema: Schema = {
  version: "17 (mock)",
  database: "shop",
  // `staging` is empty: a schema is one without tables too.
  schemas: [{ name: "audit", system: false }, { name: "public", system: false }, { name: "staging", system: false }, ...OWN],
  tables: [
    table(1, "customers", 48_000, [["id", "bigint"], ["name", "text"], ["city", "text"], ["joined", "date"]]),
    table(2, "order_items", 530_000, [["order_id", "bigint"], ["line", "integer"], ["product_id", "bigint"], ["quantity", "integer"]], [1, 2]),
    table(3, "orders", 212_000, [["id", "bigint"], ["customer_id", "bigint"], ["status", "text"], ["total", "numeric(10,2)"], ["placed_at", "timestamp with time zone"]]),
    table(4, "products", 1_200, [["id", "bigint"], ["name", "text"], ["price", "numeric(10,2)"]]),
    table(5, "big_spenders", null, [["id", "bigint"], ["name", "text"], ["spent", "numeric(12,2)"]], [], "public", "view"),
    table(11, "logins", 96_000, [["id", "bigint"], ["customer_id", "bigint"], ["at", "timestamp with time zone"], ["ip", "inet"]], [1], "audit"),
    table(12, "price_changes", 3_400, [["id", "bigint"], ["product_id", "bigint"], ["was", "numeric(10,2)"], ["now", "numeric(10,2)"]], [1], "audit"),
  ],
  links: [
    { from: 11, fromColumns: [2], to: 1, toColumns: [1], indexed: false },
    { from: 12, fromColumns: [2], to: 4, toColumns: [1], indexed: true },
    { from: 3, fromColumns: [2], to: 1, toColumns: [1], indexed: true },
    { from: 2, fromColumns: [1], to: 3, toColumns: [1], indexed: true },
    { from: 2, fromColumns: [3], to: 4, toColumns: [1], indexed: true },
  ],
};

const people = ["Mai Tran,Hanoi", "Jonas Weber,Berlin", "Ines Duarte,Lisbon", "Theo Laurent,Lyon"];
const goods: [string, number][] = [["Da Lat honey process", 18.5], ["Ceramic dripper", 24], ["Kenya AA", 21]];
const data: Record<number, Row[]> = {
  1: people.map((p, i) => [String(4821 + i), ...p.split(","), `202${i + 2}-04-11`]),
  2: Array.from({ length: 1500 }, (_, i) => [String(90_412 - Math.floor(i / 2)), String((i % 2) + 1), String(2041 + ((i * 7) % 3)), String((i % 3) + 1)]),
  3: Array.from({ length: 1000 }, (_, i) => [String(90_412 - i), String(4821 + ((i * 3) % 4)), ["packed", "paid", "shipped", "refunded"][(i * 5) % 4], (18.5 + ((i * 37) % 90)).toFixed(2), new Date(Date.UTC(2026, 11, 24, 14, 2) - i * 432_000).toISOString().replace("T", " ").replace(".000Z", "+00")]),
  4: goods.map(([n, p], i) => [String(2041 + i), n, p.toFixed(2)]),
};

/** The server's other databases. `postgres` is what a new server starts with: a schema and nothing in it.
 *  `payroll` says it can't be opened, and `warehouse` only refuses when it's tried. */
const OTHERS: Record<string, Schema> = {
  analytics: {
    version: "17 (mock)",
    database: "analytics",
    schemas: [{ name: "public", system: false }, { name: "reports", system: false }, ...OWN],
    tables: [table(21, "daily_sales", 1_460, [["day", "date"], ["orders", "integer"], ["revenue", "numeric(12,2)"]]), table(22, "top_products", null, [["product", "text"], ["sold", "integer"]], [], "reports", "view")],
    links: [],
  },
  postgres: { version: "17 (mock)", database: "postgres", schemas: [{ name: "public", system: false }, ...OWN], tables: [], links: [] },
};
// A server with many databases, as shared ones have. They hold nothing.
const MANY = ["archive", "catalog", "events", "inventory", "invoices", "loyalty", "reports", "returns", "shipping", "support"];
for (const name of MANY) OTHERS[name] = { ...OTHERS.postgres, database: name };
/** What the server keeps for itself, read when its schema is opened. */
const CATALOG: Record<string, Table[]> = {
  pg_catalog: [
    table(31, "pg_class", 420, [["oid", "oid"], ["relname", "name"], ["relnamespace", "oid"], ["relkind", '"char"'], ["reltuples", "real"]], [], "pg_catalog"),
    table(32, "pg_namespace", 6, [["oid", "oid"], ["nspname", "name"], ["nspowner", "oid"]], [], "pg_catalog"),
    table(33, "pg_stat_activity", null, [["pid", "integer"], ["usename", "name"], ["state", "text"], ["query", "text"]], [], "pg_catalog", "view"),
  ],
  information_schema: [table(41, "columns", null, [["table_schema", "name"], ["table_name", "name"], ["column_name", "name"], ["data_type", "text"]], [], "information_schema", "view"), table(42, "tables", null, [["table_schema", "name"], ["table_name", "name"], ["table_type", "text"]], [], "information_schema", "view")],
};
const DATABASES: DatabaseName[] = [...["analytics", "postgres", "shop", ...MANY].map((name) => ({ name, current: name === "shop", open: true, system: false })), { name: "payroll", current: false, open: false, system: false }, { name: "warehouse", current: false, open: true, system: false }];
/** Rows for a table that has none written out, from the types of its columns. */
const madeUp = (t: Table): Row[] => Array.from({ length: 8 }, (_, i) => t.columns.map((c) => (/int|numeric|real|oid/.test(c.type) ? String((i + 1) * (c.num === 1 ? 1 : 37)) : /date|time/.test(c.type) ? `2026-12-${String(20 + i).padStart(2, "0")}` : `${c.name} ${i + 1}`)));

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
/** The table a statement reads, with or without a schema and quotes. */
const FROM = /\bfrom\s+(?:["[]?\w+["\]]?\.)?["[]?(\w+)["\]]?/i;

/** Understands `select … from <table> … limit <n>`, or `top (<n>)`, and shows all of the table's columns. */
export function mockSql(): SqlApi {
  const open = new Map<number, { readOnly: boolean; production: boolean; sqlServer: boolean; schema: Schema }>();
  let ids = 0;
  /** Every table a connection can name: its database's, and the server's own. */
  const tables = (id: number) => [...open.get(id)!.schema.tables, ...Object.values(CATALOG).flat()];
  return {
    async open(url, readOnly, database) {
      await wait(database ? 250 : 0);
      if (database && database !== "shop" && !OTHERS[database]) throw `permission denied for database "${database}". User does not have CONNECT privilege.`;
      open.set(++ids, { readOnly, production: url.includes("prod"), sqlServer: url.includes("billing"), schema: (database && OTHERS[database]) || mockSchema });
      return { id: ids, name: url };
    },
    async close(id) {
      open.delete(id);
    },
    async setReadOnly(id, on) {
      open.get(id)!.readOnly = on;
    },
    async run(id, sql, confirmed, on): Promise<Outcome> {
      await wait(150);
      const fail = (kind: SqlError["kind"], message: string, position: number | null = null): never => {
        throw { kind, message, help: null, position, transaction: "none" } satisfies SqlError;
      };
      const done: Outcome = { rows: 0, elapsedMs: 11.2, truncated: false, cut: false, notices: [], transaction: "none", hasColumns: false };
      if (!/^\s*select\b/i.test(sql)) {
        const { readOnly, production } = open.get(id)!;
        if (readOnly) fail("readOnly", "This connection is read only. Allow edits first.");
        if (production && !confirmed) fail("confirm", "This writes to production.");
        return { ...done, rows: 1, notices: ["The made-up data doesn’t change."] };
      }
      const from = FROM.exec(sql);
      const t = tables(id).find((x) => x.name === from?.[1]);
      if (!t) return fail("failed", `relation "${from?.[1] ?? ""}" does not exist`, from ? from.index + from[0].length - from[1].length + 1 : 1);
      const rows = (data[t.id] ?? madeUp(t)).slice(0, Number(/\b(?:limit\s+|top\s*\()(\d+)/i.exec(sql)?.[1] ?? 1e4));
      on({ kind: "columns", data: t.columns.map<Column>((c) => ({ name: c.name, type: c.type, numeric: /int|numeric/.test(c.type), table: t.id, num: c.num })) });
      on({ kind: "rows", data: rows });
      return { ...done, rows: rows.length, hasColumns: true };
    },
    // A browser has no file dialog to ask with.
    async export(_, sql, format, name) {
      await wait(400);
      const from = mockSchema.tables.find((t) => new RegExp("\\bfrom\\s+" + t.name, "i").test(sql));
      return { path: name + "." + format.kind + ", made up, nothing was written", rows: from ? data[from.id].length : 0, elapsedMs: 400, transaction: "none" };
    },
    stop: async () => {},
    async plan(id, sql) {
      await wait(150);
      const from = FROM.exec(sql);
      if (from && !tables(id).some((t) => t.name === from[1])) throw { kind: "failed", message: `relation "${from[1]}" does not exist`, help: null, position: from.index + from[0].length - from[1].length + 1, transaction: "none" } satisfies SqlError;
      return open.get(id)!.sqlServer ? sqlServerPlan : postgresPlan;
    },
    async schema(id) {
      await wait(120);
      return open.get(id)!.schema;
    },
    databases: async (id) => DATABASES.map((d) => ({ ...d, current: d.name === open.get(id)!.schema.database })),
    async tablesIn(_, schema) {
      await wait(400);
      return CATALOG[schema] ?? [];
    },
    async lookUp(_, l) {
      await wait(60);
      return data[l.table].filter((r) => l.columns.every((c, i) => r[c - 1] === l.values[i])).slice(0, l.limit);
    },
    names: async (_, t, key, show, values) => data[t].filter((r) => values.includes(r[key - 1]!)).map((r) => [r[key - 1]!, r[show - 1]]),
  };
}
