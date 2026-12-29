import { expect, test } from "vitest";
import { mockSchema as schema } from "./mockSql";
import { arrange, brief, describe, fileName, firstRows, ident, offsetOf, outcomeText, script, startAt, statementAt, statements, trailSql, ways } from "./sql";
import type { Column } from "./sqlApi";

const cut = (t: string, engine: "postgres" | "sqlserver" = "postgres") => statements(t, engine).map((r) => t.slice(r.from, r.to));
const columns = (table: number, ...nums: number[]): Column[] => nums.map((num) => ({ name: schema.tables[table - 1].columns[num - 1].name, type: "", numeric: num !== 3, table, num }));

test("splits statements only where they end", () => {
  expect(cut("select 1; select 2;\n\n")).toEqual(["select 1", "select 2"]);
  expect(cut("select ';', \"a;b\", e'it\\';s' ; x")).toEqual(["select ';', \"a;b\", e'it\\';s'", "x"]);
  expect(cut("select 'it''s;' -- no; end\n, 2")).toEqual(["select 'it''s;' -- no; end\n, 2"]);
  expect(cut("/* a; /* b; */ c; */ select 1 -- last;")).toEqual(["select 1"]);
  expect(cut("do $x$ begin; $$;$$ end $x$; select a$b$c")).toEqual(["do $x$ begin; $$;$$ end $x$", "select a$b$c"]);
  expect(cut("-- nothing;\n ;; ")).toEqual([]);
  expect(cut("select 'open; ")).toEqual(["select 'open; "]);
});

test("splits T-SQL at GO, and keeps batches whole that need it", () => {
  const ms = (t: string) => cut(t, "sqlserver");
  expect(ms("select 1; select [a]];b];\nGO\nselect 3\ngo 5 -- x\nselect '\ngo later'")).toEqual(["select 1", "select [a]];b]", "select 3", "select '\ngo later'"]);
  expect(ms("declare @x int = 1; select @x;\ngo\nselect 2; select 3")).toEqual(["declare @x int = 1; select @x", "select 2", "select 3"]);
  expect(ms("begin tran; update t set a = 1; commit")).toHaveLength(3);
  expect(ms("if 1 = 1 begin select 1; select 2; end")).toHaveLength(1);
  expect(ms("drop table if exists a; select 1")).toHaveLength(2);
  expect(ms("create or alter procedure p as select 1; select 2")).toHaveLength(1);
  expect(ms("select 'declare'; select $1; select e'")).toHaveLength(3);
});

test("runs the statement at the cursor", () => {
  const t = "select 1;\nselect 2;\n";
  expect([0, 9, 10, 20].map((p) => statementAt(t, p)?.from)).toEqual([0, 0, 10, 10]);
  expect(statementAt("  ", 1)).toBeUndefined();
});

test("a comment on its own lines goes with the statement below it", () => {
  const t = "select 1; -- one\n\n-- about\n/* two */\nselect 2;\n-- the end";
  const at = (part: string) => t.slice(statementAt(t, t.indexOf(part) + 1)!.from).slice(0, 8);
  expect(["-- one", "-- about", "/* two", "select 2", "-- the end"].map(at)).toEqual(["select 1", "select 2", "select 2", "select 2", "select 2"]);
});

// How people keep a change to run by hand: comments everywhere, and lines for psql.
const SCRIPT = `-- Why: the receiver logs "it doesn't exist"; see #33
--   psql "host=<writer> user=<me>" -f this.sql

\\set ON_ERROR_STOP on
\\echo '== 1. Pre-checks; read-only =='
SELECT current_database() AS db, version();
SHOW shared_preload_libraries;                 -- must hold it; if not, STOP
SELECT r.rolname,
       r.rolconnlimit -- isn't it; so
  FROM pg_roles r WHERE r.rolname = 'monitor';

\\echo '== 2. It's the change
BEGIN;
CREATE EXTENSION IF NOT EXISTS pg_stat_statements;
-- A no-op; here in case.
GRANT pg_read_all_stats TO monitor;
COMMIT;
-- Optional: SET ROLE monitor; RESET ROLE;
-- Rollback: DROP EXTENSION pg_stat_statements;  -- removes the view
`;

test("runs a script with comments and lines for psql", () => {
  const list = (t: string, engine: "postgres" | "sqlserver" = "postgres") => script(t, engine).ranges.map((r) => t.slice(r.from, r.to));
  expect(list(SCRIPT).map(brief)).toEqual([
    "SELECT current_database() AS db, version()",
    "SHOW shared_preload_libraries",
    "SELECT r.rolname, r.rolconnlimit FROM pg_roles r WHERE r.rol",
    "BEGIN",
    "CREATE EXTENSION IF NOT EXISTS pg_stat_statements",
    "GRANT pg_read_all_stats TO monitor",
    "COMMIT",
  ]);
  expect(script(SCRIPT, "postgres").refused).toBeUndefined();
  // Leaving these out would change what the script does.
  for (const line of ["\\c other", "\\i more.sql", "\\set AUTOCOMMIT off", "\\if :x", "\\copy t from 'f'", "\\echoes"]) {
    const t = `select 1;\n${line}\ndrop table t;`;
    const { refused } = script(t, "postgres");
    expect(refused && t.slice(refused.from, refused.to)).toBe(line);
  }
  const ms = "declare @x int = 1; select @x;\nGO -- next\ninsert t values (1); select @@rowcount;\nGO 1\n";
  expect(list(ms, "sqlserver")).toEqual(["declare @x int = 1; select @x", "insert t values (1); select @@rowcount"]);
  expect(script(ms, "sqlserver").refused).toBeUndefined();
  expect(script("insert t values (1)\ngo 5", "sqlserver").refused).toEqual({ from: 20, to: 24 });
});

test("keeps a function with an unquoted body whole", () => {
  const f = "create function f(a int) returns int begin atomic select 1; select case when a > 1 then 2 end; end";
  expect(cut(`${f}; begin; select 1; end; select 2`)).toEqual([f, "begin", "select 1", "end", "select 2"]);
});

test("finds an error behind characters that take two units", () => {
  expect(offsetOf("select '👍', nope", 13)).toBe(13);
});

test("knows which columns lead somewhere", () => {
  const w = ways([...columns(3, 1, 2, 3), { name: "n", type: "", numeric: true, table: null, num: null }], schema);
  expect(w.map((x) => x?.table ?? null)).toEqual([3, 1, null, null]);
  expect(ways(columns(2, 1, 2, 3), schema).map((x) => x?.table ?? null)).toEqual([3, null, 4]);
});

test("walks from a row and writes the walk as SQL", () => {
  const c = columns(3, 1, 2);
  const w = ways(c, schema);
  const trail = startAt(w[1]!, 1, c, ["90412", "4821"], schema)!;
  expect(trail.map((s) => [s.table, s.values])).toEqual([[3, ["90412"]], [1, ["4821"]]]);
  expect(startAt(w[1]!, 1, c, ["90412", null], schema)).toBeNull();
  // Without the order's id, or with two orders in the row, it starts at the customer.
  expect(startAt(w[1]!, 0, columns(3, 2), ["4821"], schema)).toBeTruthy();
  const twice = columns(3, 1, 2, 1, 2);
  expect(startAt(ways(twice, schema)[1]!, 1, twice, ["1", "2", "3", "4"], schema)).toHaveLength(1);
  const back = { table: 3, columns: [1], values: ["90409"], via: { link: schema.links[0], back: true } };
  expect(trailSql([...trail, back], schema)).toBe("select t3.*\nfrom orders t1\njoin customers t2 on t2.id = t1.customer_id\njoin orders t3 on t3.customer_id = t2.id\nwhere t1.id = 90412\n  and t3.id = 90409");
  expect(trailSql([{ table: 1, columns: [2], values: ["O'Hara"], via: null }], schema)).toContain("t1.name = 'O''Hara'");
});

test("quotes names that need it", () => {
  expect(["orders", "Order", "user", 'a"b'].map((n) => ident(n))).toEqual(["orders", '"Order"', '"user"', '"a""b"']);
});

test("writes SQL the way each server reads it", () => {
  const t = schema.tables[2];
  expect(firstRows(t, "postgres")).toBe("select *\nfrom orders\nlimit 100");
  expect(firstRows({ ...t, schema: "dbo", name: "Order" }, "sqlserver")).toBe("select top (100) *\nfrom [Order]");
  expect(["Orders", "a]b", "user"].map((n) => ident(n, "sqlserver"))).toEqual(["Orders", "[a]]b]", "[user]"]);
  const s = { ...schema, tables: [{ ...schema.tables[0], schema: "dbo", columns: [{ num: 1, name: "id", type: "nvarchar(20)" }] }] };
  expect(trailSql([{ table: 1, columns: [1], values: ["Hà"], via: null }], s, "sqlserver")).toContain("t1.id = N'Hà'");
});

test("describes rows without repeating what's known", () => {
  expect(describe(schema.tables[0], ["4821", "Mai Tran", "Hanoi", "2022-04-11"], [])).toBe("4821, Mai Tran");
  expect(describe(schema.tables[2], ["90412", "4821", "paid", "18.50", "x"], [2])).toBe("90412, paid, 18.50");
});

test("sorts numbers as numbers and keeps empty values last", () => {
  const rows = [["10", "b"], ["9", null], [null, "a"]];
  const c = columns(3, 1, 3);
  expect(arrange(rows, c, "", { column: 0, down: false })).toEqual([1, 0, 2]);
  expect(arrange(rows, c, "", { column: 0, down: true })).toEqual([0, 1, 2]);
  expect(arrange(rows, c, " B", null)).toEqual([0]);
});

test("says what happened", () => {
  const o = { rows: 1, elapsedMs: 11.4, truncated: false };
  expect([outcomeText("select", o, true), outcomeText("update x", { ...o, rows: 0 }, false), outcomeText("create table x", { ...o, rows: 0 }, false), outcomeText("select", { ...o, rows: 10_000, truncated: true }, true)]).toEqual(["1 row in 11 ms", "0 rows changed in 11 ms", "Done in 11 ms", "First 10,000 rows in 11 ms"]);
});

test("names a file after the table", () => {
  const c = (table: number | null) => ({ name: "x", type: "", numeric: false, table, num: 1 });
  expect(fileName([c(null), c(3)], schema)).toBe("orders");
  expect(fileName([c(null)], schema)).toBe("result");
  expect(fileName([c(1)], { ...schema, tables: [{ ...schema.tables[0], name: "../Đơn hàng: 2026?" }] })).toBe("Đơn-hàng-2026");
});
