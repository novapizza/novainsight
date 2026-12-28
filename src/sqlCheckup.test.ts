import { expect, test } from "vitest";
import { full, lasted, oneLine, spare, type SqlFinding, sqlWords as words } from "./sqlCheckup";

const orders = { schema: "public", name: "orders" };
const session = { pid: 7, user: "shop", app: "api", idle: true, seconds: 4000, query: "select 1" };
const index = (over: Partial<Extract<SqlFinding, { kind: "unusedIndex" }>>): SqlFinding => ({ kind: "unusedIndex", table: orders, index: "orders_note_idx", bytes: 3e8, since: null, definition: "CREATE INDEX orders_note_idx ON public.orders USING btree (note)", ...over });
const all: SqlFinding[] = [
  { kind: "wraparound", database: "shop", age: 1.6e9, limit: 2_147_483_647 },
  { kind: "connectionsFull", used: 93, limit: 100 },
  { kind: "sequenceEnding", sequence: { schema: "public", name: "tickets_id_seq" }, column: { table: { schema: "public", name: "tickets" }, column: "id", type: "integer" }, last: 2e9, limit: 2_147_483_647 },
  { kind: "sequenceEnding", sequence: { schema: "public", name: "numbers" }, column: null, last: 900, limit: 1000 },
  { kind: "idleSlot", slot: "old_replica", bytes: 4e10 },
  { kind: "longTransactions", sessions: [session, { ...session, pid: 8, idle: false, seconds: 400 }] },
  { kind: "blocked", sessions: [{ pid: 9, user: "shop", app: "api", seconds: 95, query: "update orders set total = 0", blocker: session }, { pid: 10, user: "", app: "", seconds: 40, query: "", blocker: null }] },
  { kind: "brokenIndex", table: orders, index: "orders_code_key", bytes: 2e6, definition: "CREATE UNIQUE INDEX orders_code_key ON public.orders USING btree (code)" },
  index({}),
  { kind: "duplicateIndex", table: orders, index: "orders_customer_id_idx", sameAs: "orders_by_customer", bytes: 5e6, definition: "CREATE INDEX orders_customer_id_idx ON public.orders USING btree (customer_id)" },
  { kind: "unindexedLink", table: { schema: "public", name: "shipments" }, columns: ["order_id"], to: orders, rows: 150_000 },
  { kind: "deadRows", table: orders, live: 1000, dead: 3000, bytes: 2e7, vacuumed: null },
  { kind: "slow", queries: [{ query: "select * from orders where status = $1;", calls: 12_000, totalMs: 9e6, meanMs: 750, share: 0.4 }, { query: "select 2", calls: 50, totalMs: 6000, meanMs: 120, share: 0.1 }] },
  { kind: "autovacuumOff", everywhere: true, tables: [orders] },
];

const invoices = { schema: "dbo", name: "invoices" };
/** What SQL Server can have. Some kinds it shares with PostgreSQL, in other words. */
const onSqlServer: SqlFinding[] = [
  { kind: "logFull", used: 37e9, size: 40e9, waits: "ACTIVE_TRANSACTION" },
  { kind: "noLogBackup", hours: 212 },
  { kind: "identityEnding", table: { schema: "dbo", name: "invoice_lines" }, column: "id", type: "int", last: 1_871_000_000, limit: 2_147_483_647 },
  { kind: "longTransactions", sessions: [session] },
  { kind: "blocked", sessions: [{ pid: 71, user: "billing", app: "api", seconds: 190, query: "update dbo.invoices set status = @p1", blocker: { ...session, pid: 58 } }] },
  { kind: "unusedIndex", table: invoices, index: "ix_invoices_note", bytes: 3e8, since: Date.UTC(2026, 5, 15, 12), definition: "create index [ix_invoices_note] on [dbo].[invoices] ([note])" },
  { kind: "duplicateIndex", table: invoices, index: "ix_invoices_customer", sameAs: "ix_invoices_by_customer", bytes: 5e6, definition: "create index [ix_invoices_customer] on [dbo].[invoices] ([customer_id])" },
  { kind: "unindexedLink", table: { schema: "dbo", name: "payments" }, columns: ["invoice_id"], to: invoices, rows: 31e6 },
  { kind: "suggestedIndex", table: invoices, equality: "[status]", inequality: "[due_on]", included: "[customer_id], [total]", uses: 48_000, impact: 93 },
  { kind: "slow", queries: [{ query: "select * from dbo.invoices where status = @status", calls: 96_000, totalMs: 4e7, meanMs: 420, share: 0.38 }] },
  { kind: "autoShrink" },
  { kind: "autoClose" },
  { kind: "untrustedLinks", links: [{ table: { schema: "dbo", name: "payments" }, name: "FK_payments_invoices" }, { table: { schema: "audit", name: "Line Items" }, name: "FK lines" }] },
];

test("every finding says what it is, why, and what to do", () => {
  for (const [found, engine] of [[all, "postgres"], [onSqlServer, "sqlserver"]] as const) {
    for (const w of found.map((f) => words(f, engine))) {
      expect(w.title && w.target && w.cost && w.why && w.commands && w.advice).toBeTruthy();
      // "not null" is SQL. Any other null is a value that was never there.
      expect(JSON.stringify({ ...w, bars: w.bars?.rows })).not.toMatch(/undefined|NaN|(?<!not )null|\[object/);
    }
    expect(new Set(found.map((f) => JSON.stringify([f.kind, words(f, engine).target]))).size).toBe(found.length);
  }
});

test("on SQL Server it speaks SQL Server", () => {
  const by = (kind: SqlFinding["kind"]) => words(onSqlServer.find((f) => f.kind === kind)!, "sqlserver");
  const sql = onSqlServer.map((f) => words(f, "sqlserver")).map((w) => `${w.why} ${w.commands} ${w.advice}`).join("\n");
  expect(sql).not.toMatch(/pg_|PostgreSQL|concurrently|vacuum|regclass|\bpid\b|"/i);
  expect([by("logFull").cost, by("noLogBackup").cost, by("identityEnding").cost, by("suggestedIndex").cost, by("blocked").target]).toEqual(["92.5%", "9 days", "87.1%", "48K queries", "session 71 waits for session 58"]);
  expect(words({ kind: "noLogBackup", hours: null }, "sqlserver").cost).toBe("Never");
  expect(by("logFull").why).toContain("can’t clear it: a transaction that began long ago is still open.");
  expect(words({ kind: "logFull", used: 9e9, size: 1e10, waits: "OLDEST_PAGE" }, "sqlserver").why).toContain("can’t clear it: it waits for oldest page.");
  expect(by("longTransactions").commands).toBe("-- session 7, doing nothing: select 1\nkill 7;");
  expect(by("blocked").commands.split("\n").slice(1)).toEqual(["-- session 58: select 1", "kill 58;"]);
  expect(by("unusedIndex").commands).toContain("\ndrop index ix_invoices_note on invoices;\n-- To bring it back:\n-- create index [ix_invoices_note] on [dbo].[invoices] ([note]);");
  expect(by("unusedIndex").why).toMatch(/^No query has used it since .*2026.*, when this server last started\./);
  expect(by("duplicateIndex").commands.split("\n")[1]).toBe("drop index ix_invoices_customer on invoices;");
  expect(by("unindexedLink").commands).toBe("create index IX_payments_invoice_id on payments (invoice_id);");
  expect(by("suggestedIndex").commands).toBe("create index IX_invoices_status_due_on on invoices ([status], [due_on]) include ([customer_id], [total]);");
  expect(by("untrustedLinks").commands).toBe("alter table payments with check check constraint FK_payments_invoices;\nalter table audit.[Line Items] with check check constraint [FK lines];");
  expect(words({ kind: "unindexedLink", table: { schema: "it's", name: "Line Items" }, columns: ["Order", "n]"], to: invoices, rows: 1 }, "sqlserver").commands).toBe("create index IX_Line_Items_Order_n_ on [it's].[Line Items] ([Order], [n]]]);");
});

test("counts only indexes as space that does no work", () => {
  expect(spare(all)).toBe(2e6 + 3e8 + 5e6);
  expect(words(index({})).why).toBe("No query has used it for as long as this database has kept statistics. Every insert and update on orders still writes to it.");
  expect(words(index({ since: Date.UTC(2026, 5, 15, 12) })).why).toMatch(/^No query has used it since .*2026.*, when this database’s statistics began\./);
});

test("says the numbers plainly", () => {
  const by = (kind: SqlFinding["kind"]) => words(all.find((f) => f.kind === kind)!);
  expect([by("wraparound").cost, by("connectionsFull").cost, by("sequenceEnding").cost, by("longTransactions").cost, by("blocked").cost, by("deadRows").cost, by("slow").cost, by("unindexedLink").cost]).toEqual(["74.5%", "93.0%", "93.1%", "67 min", "95 s", "75.0% dead", "750 ms each", "150K rows"]);
  expect(by("sequenceEnding").why).toBe("It numbers tickets.id, which is an integer and so ends at 2,147,483,647. It’s at 2,000,000,000. Past the end, every insert fails.");
  expect(by("blocked").target).toBe("pid 9 waits for pid 7");
  expect(words({ kind: "brokenIndex", table: orders, index: "i", bytes: 0, definition: "CREATE INDEX i ON orders (a)" }).cost).toBe("Never read");
  expect(by("slow").why).toContain("together they are 50.0% of all the time");
  expect([30, 119, 120, 7199, 7200, 200_000].map(lasted)).toEqual(["30 s", "119 s", "2 min", "120 min", "2 hours", "2 days"]);
});

test("names are written the way SQL takes them", () => {
  expect([full(orders), full({ schema: "Shop", name: "order" }), full({ schema: "s", name: 'a"b' })]).toEqual(["orders", '"Shop"."order"', 's."a""b"']);
  const odd = { schema: "it's", name: "Line Items" };
  const w = words({ kind: "deadRows", table: odd, live: 1, dead: 1, bytes: 1, vacuumed: null });
  expect(w.commands).toContain(`where relid = '"it''s"."Line Items"'::regclass;\nvacuum (verbose) "it's"."Line Items";`);
  expect(words({ kind: "unindexedLink", table: odd, columns: ["Order", "n"], to: orders, rows: 1 }).commands).toBe(`create index concurrently on "it's"."Line Items" ("Order", n);`);
  expect(words({ kind: "idleSlot", slot: "a'); drop table x; --", bytes: 1 }).commands).toContain("pg_drop_replication_slot('a''); drop table x; --');");
});

test("another session's statement can't add one to what's copied", () => {
  const bad = "select 1\n; drop table orders; --\r\n\u2028x";
  expect(oneLine(bad)).toBe("select 1 ; drop table orders; -- x");
  expect(oneLine("a".repeat(200)).length).toBe(120);
  const found: SqlFinding[] = [
    { kind: "longTransactions", sessions: [{ ...session, query: bad }] },
    { kind: "blocked", sessions: [{ pid: 9, user: "", app: "", seconds: 95, query: bad, blocker: { ...session, query: bad } }] },
    index({ definition: `CREATE INDEX i ON t (a)\n; drop table orders` }),
  ];
  for (const f of found) for (const line of words(f).commands.split("\n")) expect(line).toMatch(/^(--|select |drop index concurrently )/);
  for (const f of found) for (const line of words(f, "sqlserver").commands.split("\n")) expect(line).toMatch(/^(--|select |kill \d+;$|drop index \S+ on \S+;$)/);
});
