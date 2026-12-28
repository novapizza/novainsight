import { expect, test } from "vitest";
import type { Schema, Table } from "./sqlApi";
import { branches, columnMark, DATABASE_NODE, databaseRows, opensFirst, schemaNode } from "./branches";

const table = (id: number, schema: string, name: string, kind: Table["kind"] = "table"): Table => ({ id, schema, name, kind, rows: 1, key: [1], columns: [{ num: 1, name: "id", type: "bigint" }, { num: 2, name: "other_id", type: "bigint" }] });
const system = [{ name: "information_schema", system: true }, { name: "pg_catalog", system: true }];
const shop: Schema = {
  version: "17",
  database: "shop",
  schemas: [{ name: "audit", system: false }, { name: "public", system: false }, { name: "staging", system: false }, ...system],
  tables: [table(1, "audit", "logins"), table(2, "public", "paid_orders", "view"), table(3, "public", "orders"), table(4, "public", "customers")],
  links: [{ from: 3, fromColumns: [2], to: 4, toColumns: [1], indexed: true }],
};

test("every schema is a branch, with or without tables", () => {
  const list = branches(shop, "postgres");
  expect(list.map((b) => b.name)).toEqual(["public", "audit", "staging", "information_schema", "pg_catalog"]);
  expect(list.find((b) => b.name === "staging")?.tables).toEqual([]);
  expect(list.find((b) => b.name === "public")?.tables?.map((t) => t.name)).toEqual(["customers", "orders", "paid_orders"]);
});

test("the server's own schemas wait until they're read", () => {
  expect(branches(shop, "postgres").find((b) => b.name === "pg_catalog")?.tables).toBeNull();
  expect(branches(shop, "postgres", { pg_catalog: "reading" }).find((b) => b.name === "pg_catalog")?.tables).toBeNull();
  const read = branches(shop, "postgres", { pg_catalog: [table(9, "pg_catalog", "pg_class")] });
  expect(read.find((b) => b.name === "pg_catalog")?.tables?.map((t) => t.name)).toEqual(["pg_class"]);
});

test("a database without tables still shows its schemas", () => {
  const empty: Schema = { version: "17", database: "postgres", schemas: [{ name: "public", system: false }, ...system], tables: [], links: [] };
  expect(branches(empty, "postgres").map((b) => b.name)).toEqual(["public", "information_schema", "pg_catalog"]);
  expect(opensFirst(branches(empty, "postgres"))).toEqual([DATABASE_NODE]);
});

test("an engine that names no schemas has those of its tables", () => {
  const old = { ...shop, schemas: undefined } as unknown as Schema;
  expect(branches(old, "postgres").map((b) => b.name)).toEqual(["public", "audit"]);
});

test("SQL Server's usual schema is dbo", () => {
  const billing: Schema = { ...shop, schemas: [{ name: "archive", system: false }, { name: "dbo", system: false }, { name: "sys", system: true }], tables: [table(1, "archive", "old"), table(2, "dbo", "invoices")] };
  expect(branches(billing, "sqlserver").map((b) => b.name)).toEqual(["dbo", "archive", "sys"]);
});

test("one schema with tables opens by itself, several don't", () => {
  expect(opensFirst(branches(shop, "postgres"))).toEqual([DATABASE_NODE]);
  const one = { ...shop, tables: shop.tables.filter((t) => t.schema === "public") };
  expect(opensFirst(branches(one, "postgres"))).toEqual([DATABASE_NODE, schemaNode("public")]);
});

test("databases are in the order of their names, the server's own last", () => {
  const list = [{ name: "analytics", current: false, open: true, system: false }, { name: "master", current: false, open: true, system: true }, { name: "shop", current: true, open: true, system: false }, { name: "zebra", current: false, open: false, system: false }];
  expect(databaseRows(list, "shop").map((d) => d.name)).toEqual(["analytics", "shop", "zebra", "master"]);
  // Opening another one moves nothing.
  expect(databaseRows(list, "zebra").map((d) => [d.name, d.current])).toEqual([["analytics", false], ["shop", false], ["zebra", true], ["master", false]]);
  // Before the server has told, or when it won't.
  expect(databaseRows(null, "shop")).toEqual([{ name: "shop", current: true, open: true, system: false }]);
  expect(databaseRows(list.slice(0, 2), "shop").map((d) => [d.name, d.current])).toEqual([["analytics", false], ["shop", true], ["master", false]]);
});

test("columns are marked as key or link", () => {
  const orders = shop.tables[2];
  expect([columnMark(shop, orders, 1), columnMark(shop, orders, 2), columnMark(shop, shop.tables[0], 2)]).toEqual(["key", "link", null]);
});
