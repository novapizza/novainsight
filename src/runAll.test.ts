import { expect, test } from "vitest";
import { runAll } from "./runAll";
import type { Column, Event, Outcome } from "./sqlApi";

const column: Column = { name: "n", type: "int", numeric: true, table: null, num: null };
const ok: Outcome = { rows: 0, elapsedMs: 5, truncated: false, cut: false, notices: [], transaction: "none", hasColumns: false };
/** `select …` returns a row, `two` two results, `update` changes rows, `bad` fails after its first row. */
const server = (ran: string[]) => async (sql: string, on: (e: Event) => void): Promise<Outcome> => {
  ran.push(sql);
  const give = (v: string) => (on({ kind: "columns", data: [column] }), on({ kind: "rows", data: [[v]] }));
  if (sql === "ask") throw { kind: "confirm" };
  if (sql === "bad") throw (give("half"), { kind: "failed", message: "no" });
  if (sql === "slow") throw (give("half"), { kind: "timedOut" });
  if (sql === "update") return { ...ok, rows: 3 };
  if (sql === "note") return { ...ok, notices: ["hello"] };
  if (sql === "two") give("a");
  if (!/^(select|two)/.test(sql)) return ok;
  give(sql);
  return { ...ok, rows: 1, hasColumns: true, truncated: sql === "select more" };
};
const go = async (sqls: string[], extra: Partial<Parameters<typeof runAll>[0]> = {}) => {
  const ran: string[] = [];
  const r = await runAll({ list: sqls.map((sql) => ({ sql, from: null })), before: null, batches: false, run: server(ran), goesOn: () => true, onDone: () => {}, onResults: () => {}, ...extra });
  return { ...r, ran, values: r.results.map((x) => x.rows[0]?.[0]) };
};

test("keeps what every statement returned", async () => {
  const r = await go(["select 1", "begin", "update", "note", "select more"]);
  expect(r.values).toEqual(["select 1", "select more"]);
  expect(r.results.map((x) => !!x.more)).toEqual([false, true]);
  expect([r.status, r.notices, r.wrong]).toEqual(["5 statements in 25 ms, 3 rows changed", ["hello"], null]);
  expect((await go(["update"])).status).toBe("3 rows changed in 5.0 ms");
  expect((await go(["two"], { batches: true })).status).toBe("2 results in 5.0 ms");
});

test("stops at the first that goes wrong", async () => {
  const r = await go(["select 1", "bad", "select 2"]);
  expect([r.ran, r.values, r.status, r.wrong?.at]).toEqual([["select 1", "bad"], ["select 1"], "Stopped at 2 of 3", 1]);
  // Rows that came in before a limit was reached stay, and so do a batch's.
  expect((await go(["slow"])).values).toEqual(["half"]);
  expect((await go(["bad"], { batches: true })).values).toEqual(["half"]);
});

test("starts nothing more after Stop", async () => {
  let n = 0;
  const r = await go(["select 1", "select 2", "select 3"], { goesOn: () => ++n < 2 });
  expect([r.ran.length, r.status]).toEqual([2, "Stopped at 3 of 3"]);
});

test("goes on where it asked", async () => {
  const first = await go(["select 1", "note", "ask", "select 2"]);
  expect([first.wrong, first.done]).toEqual([{ at: 2, raw: { kind: "confirm" } }, 2]);
  const r = await go(["update", "select 2"], { before: first });
  expect([r.values, r.notices, r.status]).toEqual([["select 1", "select 2"], ["hello"], "4 statements in 20 ms, 3 rows changed"]);
});

test("keeps a limited number of results", async () => {
  const r = await go(Array.from({ length: 60 }, (_, i) => `select ${i}`));
  expect([r.ran.length, r.results.length, r.notices]).toEqual([60, 50, ["10 more results aren’t shown."]]);
});

test("puts rows that arrive late where they belong", async () => {
  let late = () => {};
  let seen: (string | null | undefined)[] = [];
  await go(["first", "second"], {
    run: async (sql, on) => {
      const give = () => (on({ kind: "columns", data: [column] }), on({ kind: "rows", data: [[sql]] }));
      if (sql === "first") late = give;
      else give();
      return { ...ok, rows: 1, hasColumns: true };
    },
    onResults: (all) => void (seen = all.map((x) => x.rows[0]?.[0])),
  });
  late();
  expect(seen).toEqual(["first", "second"]);
});
