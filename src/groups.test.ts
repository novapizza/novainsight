import { expect, test } from "vitest";
import type { KeyNode } from "./api";
import { hasAny, only } from "./groups";

const leaf = (name: string, keys: number, never: number, picks: string[]): KeyNode => ({
  name,
  keys,
  bytes: keys * 100,
  types: [keys, 0, 0, 0, 0, 0, 0, 0],
  ttl: [never, keys - never, 0, 0],
  idle: [0, 0, 0, 0],
  examples: [`${name}:any`],
  picks: { types: [[`${name}:any`], [], [], [], [], [], [], []], ttl: [picks, [`${name}:soon`], [], []], idle: [[], [], [], []] },
  children: [],
});

const root: KeyNode = {
  name: "",
  keys: 300,
  bytes: 30_000,
  types: [300, 0, 0, 0, 0, 0, 0, 0],
  ttl: [150, 150, 0, 0],
  idle: [0, 0, 0, 0],
  examples: [],
  children: [leaf("cache", 200, 150, ["cache:1", "cache:2"]), leaf("session", 100, 0, [])],
};

test("keeps only the keys of a group, and the prefixes that have some", () => {
  const never = only(root, { mode: "ttl", index: 0 })!;
  expect([never.keys, never.bytes]).toEqual([150, 15_000]);
  expect(never.children.map((c) => [c.name, c.keys, c.bytes])).toEqual([["cache", 150, 15_000]]);
  expect(never.children[0].ttl).toEqual([150, 0, 0, 0]);
  expect(never.children[0].types[0]).toBe(150);
  // Examples are keys of the group, not any keys of the prefix.
  expect(never.children[0].examples).toEqual(["cache:1", "cache:2"]);
});

test("says when nothing is left", () => {
  expect(only(root, { mode: "idle", index: 0 })).toBeNull();
  expect([hasAny(root, { mode: "ttl", index: 0 }), hasAny(root, { mode: "idle", index: 3 })]).toEqual([true, false]);
});
