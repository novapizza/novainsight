import { expect, test } from "vitest";
import type { KeyView, Row } from "./api";
import { compare, invert, parseSpan, pathLabel, prefixPattern, problem, span, toChanges, same } from "./edits";

const row = (id: string, value: string): Row => ({ id, value, locked: null });
const view = (rows: Row[], truncated = false): KeyView => ({ key: "k", kind: "hash", ttl: null, bytes: 1, length: rows.length, truncated, big: false, rows, stream: null });

test("a draft becomes changes, adds and removes included, and can be undone", () => {
  const rows = [row("a", "1"), row("b", "2")];
  const changes = toChanges(rows, { a: "9", b: null, c: "3", d: null });
  expect(changes).toEqual([{ id: "a", was: "1", now: "9" }, { id: "b", was: "2", now: null }, { id: "c", was: null, now: "3" }]);
  expect(toChanges(rows, { a: "1" })).toEqual([]);
  expect(invert(changes)[2]).toEqual({ id: "c", was: "3", now: null });
});

test("compares versions, and doesn't guess about rows out of view", () => {
  const before = view([row("a", "1"), row("b", "2")]);
  const after = [row("a", "9"), row("c", "3")];
  const { notes, removed } = compare(view(after), before);
  expect([...notes]).toEqual([["a", { kind: "changed", was: "1" }], ["c", { kind: "added" }], ["b", { kind: "removed" }]]);
  expect(removed).toEqual([row("b", "2")]);
  expect([...compare(view(after, true), before).notes.keys()]).toEqual(["a"]);
});

test("tells the same data from changed data, whatever the order", () => {
  const one = view([row("a", "1"), row("b", "2")]);
  expect(same(one, view([row("b", "2"), row("a", "1")]))).toBe(true);
  expect(same(one, view([row("a", "1"), row("b", "3")]))).toBe(false);
  expect([same(one, null), same(null, null)]).toEqual([false, true]);
});

test("checks scores and JSON before writing", () => {
  expect([problem("zset", "1e3"), problem("zset", "-inf"), problem("json", '"x"'), problem("hash", "x")]).toEqual([null, null, null, null]);
  expect([problem("zset", ""), problem("zset", "ten"), problem("json", "x")].every(Boolean)).toBe(true);
});

test("reads and writes lengths of time", () => {
  expect([parseSpan("90"), parseSpan("30m"), parseSpan("1d 12h"), parseSpan("0"), parseSpan("soon"), parseSpan("5x")]).toEqual([90, 1800, 129600, null, null, null]);
  expect([span(500), span(65_000), span(3_600_000), span(90_000_000)]).toEqual(["1s", "1m 05s", "1h", "1d 01h"]);
});

test("shows paths and searches the way people write them", () => {
  expect([pathLabel('$["price"]["amount"]'), pathLabel('$["a b"][0]'), pathLabel("$")]).toEqual(["price.amount", '["a b"][0]', "(whole document)"]);
  expect([prefixPattern(["cache", "page"]), prefixPattern(["user", "(3 smaller)"]), prefixPattern(["user", "*", "cart"]), prefixPattern([])]).toEqual(["cache:page*", "user*", "user:*:cart*", ""]);
});
