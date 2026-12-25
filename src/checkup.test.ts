import { expect, test } from "vitest";
import { type Finding, freeable, quote, staleOnly, words } from "./checkup";

const never = (over: Partial<Extract<Finding, { kind: "neverExpires" }>>): Finding => ({ kind: "neverExpires", path: ["cart"], passing: false, keys: 1000, bytes: 5e6, never: 1000, stale: 900, staleBytes: 4.5e6, idle: [0, 50, 50, 900], ...over });

test("promises to free only what nobody uses", () => {
  expect(freeable([never({}), never({ passing: true, stale: 0, staleBytes: 0 }), { kind: "bigKey", key: "k", type: "hash", bytes: 9e9, length: 5 }])).toBe(4.5e6);
  expect([words(never({})).cost, words(never({ passing: true, stale: 0, staleBytes: 0 })).cost]).toEqual(["4.5 MB", "Holds 5.0 MB"]);
});

test("spares keys in use unless the name says they're passing", () => {
  expect([staleOnly(never({})), staleOnly(never({ passing: true }))]).toEqual([true, false]);
  expect(words(never({})).why).toBe("1,000 keys here have no expiry, and 90.0% haven’t been used for 30 days.");
});

test("a key name can't add a command to what's copied", () => {
  expect(["session:*", "a b", "x\r\nFLUSHALL", 'say "hi"\\', "$(id)", "\u202e", "giỏ hàng"].map(quote)).toEqual(["session:*", '"a b"', '"x\\x0d\\x0aFLUSHALL"', '"say \\"hi\\"\\\\"', '"\\x24(id)"', '"\\xe2\\x80\\xae"', '"giỏ hàng"']);
  const bad = "x\nFLUSHALL";
  const all: Finding[] = [never({ path: [bad] }), { kind: "bigKey", key: bad, type: "stream", bytes: 1, length: 1 }, { kind: "bigKey", key: bad, type: "hash", bytes: 1, length: 1 }, { kind: "slow", commands: [{ command: "GET", argument: bad, count: 1, maxMs: 1 }] }];
  for (const f of all) expect(words(f).commands).not.toMatch(/^FLUSHALL/m);
});

test("every finding says what it is, why, and what to do", () => {
  const all: Finding[] = [{ kind: "saveFailed" }, { kind: "memoryFull", used: 95, limit: 100, policy: "noeviction" }, { kind: "noLimit", used: 1e9 }, { kind: "fragmented", ratio: 2.04, used: 2e8 }, never({}), { kind: "bigKey", key: "s", type: "stream", bytes: 2e6, length: 10 }, { kind: "bigKey", key: "m", type: "MBbloom--", bytes: 2e6, length: 0 }, { kind: "slow", commands: [{ command: "KEYS", argument: "*", count: 2, maxMs: 412 }] }, { kind: "hot", keys: [{ key: "a", uses: 200 }] }];
  for (const w of all.map(words)) {
    expect(w.title && w.target && w.cost && w.why && w.commands).toBeTruthy();
    expect(JSON.stringify(w)).not.toMatch(/undefined|NaN|null,"value/);
  }
  expect(all.filter((f) => !words(f).advice).map((f) => f.kind)).toEqual(["neverExpires"]);
});
