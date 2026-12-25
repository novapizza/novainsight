import { expect, test } from "vitest";
import type { Connection } from "./api";
import { safety } from "./connections";
import { commandItems, keyItems, preview, queryItems, remember, search, tableItems } from "./search";
import { mockSchema } from "./mockSql";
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
  expect(found("CHECKUP")).toEqual(["Run a checkup Command"]);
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

test("tells how safe an address is", () => {
  const weak = (a: string) => safety(a).weak;
  for (const a of ["redis://cache.example:6379", "rediss://cache.example#insecure", "postgres://db.example/shop?sslmode=require", "postgres://db.example/shop?sslmode=disable", "postgres://db.example/shop?sslmode=prefer", "sqlserver://db.example?encrypt=false", "sqlserver://db.example?trustServerCertificate=true", "Server=db.example;Encrypt=no", "Server=db.example;Trust Server Certificate=True;Database=x"]) expect([a, weak(a)]).toEqual([a, true]);
  for (const a of ["redis://localhost", "rediss://cache.example", "postgres://db.example/shop", "postgres://db.example/shop?sslmode=verify-full", "sqlserver://db.example", "Server=db.example;Database=x", "postgres://localhost/shop"]) expect([a, weak(a)]).toEqual([a, false]);
});
