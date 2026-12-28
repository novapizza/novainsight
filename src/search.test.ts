import { expect, test } from "vitest";
import type { Connection } from "./api";
import { safetyText } from "./connections";
import { commandItems, keyItems, preview, queryItems, remember, savedItems, search, tableItems } from "./search";
import { mockSchema } from "./mockSql";
import { sameName } from "./queries";
import { rawLine, rawWidths, tabbed } from "./sql";
import type { Column } from "./sqlApi";

const pg: Connection = { engine: "postgres", name: "shop-orders", detail: "", url: "a", env: "Local" };
const ms: Connection = { engine: "sqlserver", name: "shop-billing", detail: "", url: "b", env: "Local" };
const redis: Connection = { engine: "redis", name: "shop-cache", detail: "", url: "c", env: "Local" };
const all = [...tableItems(pg, mockSchema), ...tableItems(ms, mockSchema), ...keyItems(redis, { keys: [{ key: "orders:stream", kind: "stream" }], next: null }), ...commandItems([pg, ms, redis])];
const found = (text: string, here?: string) => search(all, text, here).map((i) => `${i.name} ${i.kind}`);

test("puts the best match first", () => {
  expect(found("orders").slice(0, 2)).toEqual(["orders Table", "public.orders Table"]);
  expect(found("orders", "b")[0]).toBe("orders Table");
  expect(found("ord")).toContain("orders:stream Key");
  expect(found("items billing")).toEqual(["public.order_items Table"]);
  expect(found("orders shop-orders").slice(0, 1)).toEqual(["orders Table"]);
  expect(found("shop-orders")[0]).toBe("Open shop-orders Command");
  expect(found("CHECKUP")).toEqual(["Run a checkup Command", "Run a checkup Command", "Run a checkup Command"]);
  expect(commandItems([pg, ms, redis]).filter((i) => i.name === "Run a checkup").map((i) => i.detail)).toEqual(["shop-orders", "shop-billing", "shop-cache"]);
  expect(found("zzz")).toEqual([]);
  expect(found("").length).toBe(all.length);
});

test("says what a table is", () => {
  const p = preview(mockSchema, mockSchema.tables[2]);
  expect(p.about).toBe("212K rows. Referenced by order_items.");
  expect(p.facts.slice(0, 2)).toEqual([["id", "bigint, primary key"], ["customer_id", "bigint, to customers"]]);
});

test("remembers each query once, and only so many", () => {
  for (let i = 0; i < 150; i++) remember("a", `select ${i}`, 1, 1);
  remember("a", "select 149", 2, 1);
  remember("gone", "select 1", 1, 1);
  remember("a", "x".repeat(30_000), 1, 1);
  const list = queryItems([pg]);
  expect(list.length).toBe(99);
  expect(list[0].facts?.[0]).toEqual(["took", "2.0 ms"]);
});

test("writes results as text", () => {
  const columns = [["id", true], ["note", false]].map(([name, numeric]) => ({ name, numeric, type: "", table: null, num: null })) as Column[];
  const rows = [["7", "a\nb\t\"c\""], ["1234", null], ["1", "x".repeat(200)]];
  const widths = rawWidths(columns, rows);
  expect(widths).toEqual([4, 80]);
  expect(rawLine(rows[0], columns, widths).trimEnd()).toBe('   7 | a↵b "c"');
  expect(rawLine(rows[1], columns, widths).trimEnd()).toBe("1234 | NULL");
  expect(tabbed(columns, rows, [1, 0])).toBe('id\tnote\n1234\t\n7\t"a\nb\t""c"""');
});

test("copied text can't become a formula", () => {
  const cell = (v: string) => tabbed([], [[v]], [0]).split("\n").slice(1).join("\n");
  for (const v of ["=1+1", "@SUM(1)", "+cmd|'/c calc'!A1", "-cmd|x", " =1"]) expect(cell(v)).toBe(`'${v}`);
  expect(cell("\t=1")).toBe('"\'\t=1"');
  for (const v of ["-7.5", "-1e-5", "+45 12 34 56 78", "2026-12-25", "a=b"]) expect(cell(v)).toBe(v);
});

test("warns about addresses others could read along with", () => {
  expect(safetyText("redis", { local: false, way: "open" }).weak).toBe(true);
  expect(safetyText("redis", { local: true, way: "open" }).weak).toBe(false);
  expect(safetyText("postgres", { local: false, way: "unchecked" }).weak).toBe(true);
  expect(safetyText("sqlserver", { local: false, way: "checked" }).weak).toBe(false);
});

test("finds saved queries by name, and lists them once", () => {
  const q = { id: 7, connection: "a", name: "Orders by city", sql: "select 149" };
  const other = { ...q, id: 8, connection: "gone" };
  const [item, ...rest] = savedItems([pg], [q, other]);
  expect([item.name, item.detail, item.kind, rest.length]).toEqual(["Orders by city", "Saved by you, shop-orders", "Query", 0]);
  expect(search([...all, item], "city orders", "a")[0]).toBe(item);
  const ran = (saved = [q]) => queryItems([pg], saved).filter((i) => i.name === "select 149").length;
  expect([ran([]), ran(), ran([other])]).toEqual([1, 0, 1]);
  expect([sameName([q], "a", " orders BY city ")?.id, sameName([q], "b", "Orders by city")]).toEqual([7, undefined]);
});
