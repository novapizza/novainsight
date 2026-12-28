import { expect, test } from "vitest";
import type { Table } from "./sqlApi";
import { close, keep, noTabs, openTable, QUERY, show, type Tabs } from "./tabs";

const table = (id: number, name: string): Table => ({ id, schema: "public", name, kind: "table", rows: 1, key: [1], columns: [{ num: 1, name: "id", type: "bigint" }] });
const [customers, orders, products] = [table(1, "customers"), table(2, "orders"), table(3, "products")];
const names = (tabs: Tabs) => tabs.data.map((t) => `${t.table.name}${t.kept ? "!" : ""}`);
const front = (tabs: Tabs) => tabs.data.find((t) => t.id === tabs.front)?.table.name ?? tabs.front;

test("a table opens in the one tab that isn't kept", () => {
  let tabs = openTable(noTabs, customers);
  expect([names(tabs), front(tabs)]).toEqual([["customers"], "customers"]);
  const first = tabs.data[0].id;
  tabs = openTable(tabs, orders);
  expect([names(tabs), front(tabs)]).toEqual([["orders"], "orders"]);
  // Nothing of the table before may stay, so it's a tab of its own to the screen.
  expect(tabs.data[0].id).not.toBe(first);
});

test("a kept tab stays, and the next table goes beside it", () => {
  let tabs = openTable(noTabs, customers);
  tabs = keep(tabs, tabs.data[0].id);
  tabs = openTable(tabs, orders);
  tabs = openTable(tabs, products);
  expect([names(tabs), front(tabs)]).toEqual([["customers!", "products"], "products"]);
  expect(keep(tabs, 99)).toBe(tabs);
});

test("the tab that isn't kept keeps its place", () => {
  let tabs = openTable(noTabs, customers);
  tabs = openTable(keep(tabs, tabs.data[0].id), orders);
  tabs = openTable(tabs, products, true);
  expect(names(tabs)).toEqual(["customers!", "products!"]);
  tabs = openTable(tabs, orders);
  tabs = openTable(tabs, customers);
  expect([names(tabs), front(tabs)]).toEqual([["customers!", "products!", "orders"], "customers"]);
});

test("a table that has a tab comes forward in it", () => {
  let tabs = openTable(noTabs, customers);
  const same = tabs.data[0].id;
  tabs = show(tabs, QUERY);
  tabs = openTable(tabs, customers);
  expect([tabs.data.length, tabs.front, tabs.data[0].kept]).toEqual([1, same, false]);
  // Asked for twice, it stays.
  expect(names(openTable(tabs, customers, true))).toEqual(["customers!"]);
  expect(names(openTable(noTabs, orders, true))).toEqual(["orders!"]);
});

test("closing brings the next tab forward, then the one before, then the query", () => {
  let tabs = noTabs;
  for (const t of [customers, orders, products]) tabs = openTable(tabs, t, true);
  const [a, b, c] = tabs.data.map((t) => t.id);
  tabs = show(tabs, b);
  tabs = close(tabs, b);
  expect([names(tabs), front(tabs)]).toEqual([["customers!", "products!"], "products"]);
  tabs = close(tabs, c);
  expect(front(tabs)).toBe("customers");
  // A tab in the back closes without changing what's in front.
  tabs = openTable(tabs, orders);
  tabs = close(show(tabs, QUERY), a);
  expect([names(tabs), tabs.front]).toEqual([["orders"], QUERY]);
  tabs = close(show(tabs, tabs.data[0].id), tabs.data[0].id);
  expect([tabs.data, tabs.front]).toEqual([[], QUERY]);
  expect(close(tabs, 99)).toBe(tabs);
});

test("only a tab that's there can come forward", () => {
  const tabs = openTable(noTabs, customers);
  expect(show(tabs, 99)).toBe(tabs);
  expect(show(tabs, QUERY).front).toBe(QUERY);
});
