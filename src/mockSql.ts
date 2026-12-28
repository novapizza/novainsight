// Real plans, of a join on each kind of server.
import sqlServerPlan from "./planSamples/ms-join.xml?raw";
import postgresPlan from "./planSamples/pg-verbose.json?raw";
import type { Column, Outcome, Row, Schema, SqlApi, SqlError, Table } from "./sqlApi";

const table = (id: number, name: string, rows: number, columns: [string, string][], key = [1]): Table => ({ id, schema: "public", name, kind: "table", rows, key, columns: columns.map(([n, type], i) => ({ num: i + 1, name: n, type })) });
export const mockSchema: Schema = {
  version: "17 (mock)",
  tables: [
    table(1, "customers", 48_000, [["id", "bigint"], ["name", "text"], ["city", "text"], ["joined", "date"]]),
    table(2, "order_items", 530_000, [["order_id", "bigint"], ["line", "integer"], ["product_id", "bigint"], ["quantity", "integer"]], [1, 2]),
    table(3, "orders", 212_000, [["id", "bigint"], ["customer_id", "bigint"], ["status", "text"], ["total", "numeric(10,2)"], ["placed_at", "timestamp with time zone"]]),
    table(4, "products", 1_200, [["id", "bigint"], ["name", "text"], ["price", "numeric(10,2)"]]),
  ],
  links: [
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

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
/** The table a statement reads, with or without a schema and quotes. */
const FROM = /\bfrom\s+(?:["[]?(?:public|dbo)["\]]?\.)?["[]?(\w+)["\]]?/i;

/** Understands `select … from <table> … limit <n>`, or `top (<n>)`, and shows all of the table's columns. */
export function mockSql(): SqlApi {
  const open = new Map<number, { readOnly: boolean; production: boolean; sqlServer: boolean }>();
  let ids = 0;
  return {
    async open(url, readOnly) {
      open.set(++ids, { readOnly, production: url.includes("prod"), sqlServer: url.includes("billing") });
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
      const t = mockSchema.tables.find((x) => x.name === from?.[1]);
      if (!t) return fail("failed", `relation "${from?.[1] ?? ""}" does not exist`, from ? from.index + from[0].length - from[1].length + 1 : 1);
      const rows = data[t.id].slice(0, Number(/\b(?:limit\s+|top\s*\()(\d+)/i.exec(sql)?.[1] ?? 1e4));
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
      if (from && !mockSchema.tables.some((t) => t.name === from[1])) throw { kind: "failed", message: `relation "${from[1]}" does not exist`, help: null, position: from.index + from[0].length - from[1].length + 1, transaction: "none" } satisfies SqlError;
      return open.get(id)!.sqlServer ? sqlServerPlan : postgresPlan;
    },
    schema: async () => mockSchema,
    async lookUp(_, l) {
      await wait(60);
      return data[l.table].filter((r) => l.columns.every((c, i) => r[c - 1] === l.values[i])).slice(0, l.limit);
    },
    names: async (_, t, key, show, values) => data[t].filter((r) => values.includes(r[key - 1]!)).map((r) => [r[key - 1]!, r[show - 1]]),
  };
}
