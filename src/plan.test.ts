import { expect, test } from "vitest";
import { type PlanStatement, type PlanStep, readPlan } from "./plan";
import { place } from "./PlanTree";
import { readXml } from "./xml";

// Real plans from the test servers of `npm run db:up`: PostgreSQL 17 and SQL Server 2022.
const samples = import.meta.glob<string>("./planSamples/*", { query: "?raw", import: "default", eager: true });
const read = (name: string): PlanStatement[] => readPlan(name.startsWith("ms-") ? "sqlserver" : "postgres", samples[`./planSamples/${name}`]);
const steps = (s: PlanStatement): PlanStep[] => {
  const all: PlanStep[] = [];
  const add = (step: PlanStep) => (all.push(step), step.inputs.forEach(add));
  if (s.root) add(s.root);
  return all;
};
/** Each step as its depth, name and what it reads. */
const tree = (s: PlanStatement): string[] => {
  const lines: string[] = [];
  const add = (step: PlanStep, depth: number) => (lines.push(`${"  ".repeat(depth)}${step.op}${step.detail ? ` (${step.detail})` : ""}${step.on ? ` on ${step.on}` : ""}`), step.inputs.forEach((i) => add(i, depth + 1)));
  if (s.root) add(s.root, 0);
  return lines;
};
const flags = (s: PlanStatement) => s.flags.map((f) => `${f.level} ${f.title} at ${f.step}`);

test("reads elements and attributes of XML", () => {
  const [root] = readXml(`<?xml version="1.0"?><!-- <not this> --><p:Plan xmlns:p="x" Text="a &lt; b &amp;&amp; c > d&#xD;&#10;&apos;e&apos;" Other='say "hi"'><Step Id="1"/><Step Id="2">text<Inner></Inner></Step></p:Plan>`);
  expect(root).toEqual({ name: "Plan", attrs: { Text: "a < b && c > d\r\n'e'", Other: 'say "hi"' }, children: [{ name: "Step", attrs: { Id: "1" }, children: [] }, { name: "Step", attrs: { Id: "2" }, children: [{ name: "Inner", attrs: {}, children: [] }] }] });
  for (const cut of ["<Plan><Step>", "<Plan></Step>", `<Plan Text="never ends`, "<!-- <Plan/>"]) expect(() => readXml(cut)).toThrow();
  expect(readXml("no tags at all")).toEqual([]);
});

test("reads a PostgreSQL plan as the server names its steps", () => {
  const [s] = read("pg-join.json");
  expect(tree(s)).toEqual(["Limit", "  Nested Loop", "    Gather Merge", "      Sort", "        Parallel Seq Scan on orders o", "    Memoize", "      Index Scan on customers c"]);
  expect([s.cost, s.steps]).toEqual([6631.85, 7]);
  expect(flags(s)).toEqual(["medium Reads a whole table at 4", "medium A loop that runs very often at 1"]);
  // The inner side runs once for each of the 35,171 outer rows, and that's where the cost is.
  const [, loop, , , , memo, lookup] = steps(s);
  expect([memo.runs, lookup.runs, lookup.kind]).toEqual([35171, 35171, "seek"]);
  expect(lookup.share).toBeGreaterThan(0.5);
  expect(loop.share).toBe(0);
  expect(lookup.code).toEqual([["Index condition", "(id = o.customer_id)"]]);
  expect(lookup.facts.slice(0, 3)).toEqual([["Cost, first row to last", "0.29 to 0.36"], ["Index", "customers_pkey"], ["Row width", "19 bytes"]]);
  expect(lookup.about).toBe("Finds rows through an index, then fetches them from the table.");

  // Asked as the app asks, the server also says which schema, which columns, and more of how.
  const [verbose] = read("pg-verbose.json");
  expect(tree(verbose)).toEqual(tree(s));
  const [, join, gather, sort, scan, , seek] = steps(verbose);
  expect(seek.code).toEqual([["Object", "public.customers"], ["Index condition", "(c.id = o.customer_id)"], ["Output", "c.name\nc.id"]]);
  expect(seek.facts).toEqual([["Cost, first row to last", "0.29 to 0.36"], ["Index", "customers_pkey"], ["Row width", "19 bytes"], ["Direction", "Forward"], ["Parallel", "No"]]);
  expect(join.facts).toContainEqual(["Inner side is unique", "Yes"]);
  // What's under a gather runs in its workers, the gather itself doesn't.
  expect([gather, sort, scan].map((x) => x.facts.find(([label]) => label === "Parallel")?.[1])).toEqual(["No", "Yes", "Yes"]);
  expect(steps(verbose)[5].code[0]).toEqual(["Cache key", "o.customer_id"]);

  const [sub] = read("pg-sub.json");
  expect(tree(sub)).toEqual(["Index Scan on customers c", "  Aggregate (SubPlan 1)", "    Index Only Scan on orders o"]);
  expect(steps(sub).map((x) => x.runs)).toEqual([1, 49, 49]);
  expect(tree(read("pg-seek.json")[0])).toEqual(["Bitmap Heap Scan on orders", "  Bitmap Index Scan on orders_by_customer"]);
});

test("a step's share is of all steps, so it never passes the whole", () => {
  for (const name of Object.keys(samples)) {
    for (const s of read(name.replace("./planSamples/", ""))) {
      const shares = steps(s).map((x) => x.share);
      expect(shares.reduce((a, b) => a + b, 0), name).toBeCloseTo(1, 6);
      expect(Math.min(...shares), name).toBeGreaterThanOrEqual(0);
    }
  }
});

test("says nothing about a plan that is fine", () => {
  // A small table read whole, a whole table that is asked for, an index used a few times.
  for (const name of ["pg-tiny.json", "pg-loop.json", "pg-seek.json", "pg-sub.json", "pg-actual-loop.json", "ms-tiny.xml", "ms-lookup.xml", "ms-two.xml"]) {
    expect(read(name).flatMap(flags), name).toEqual([]);
  }
});

test("reads what a PostgreSQL statement really did", () => {
  const [s] = read("pg-actual.json");
  expect(tree(s).slice(0, 5)).toEqual(["Sort", "  Finalize GroupAggregate", "    Gather Merge", "      Sort", "        Partial HashAggregate"]);
  expect(flags(s)).toEqual(["medium Hash table went to disk at 7"]);
  const scan = steps(s)[8];
  expect([scan.rows, scan.actual, scan.runs]).toEqual([87466, 69960, 3]);
  expect(scan.facts).toContainEqual(["Rows the filter removed", "707"]);

  const [sorted] = read("pg-actual-sort.json");
  expect(sorted.flags).toEqual([{ level: "medium", title: "Sorted on disk", text: "This sort didn’t fit in memory and used 7.3 MB on disk. A higher work_mem keeps it in memory, and so does sorting fewer or narrower rows.", step: "1" }]);
  expect(steps(read("pg-actual-loop.json")[0]).map((x) => [x.actual, x.runs])).toEqual([[879, 1], [199, 1], [4, 199]]);
});

test("reads a SQL Server plan, each step with what is its own", () => {
  const [s] = read("ms-lookup.xml");
  // A join reads no table itself: only its inputs do.
  expect(tree(s)).toEqual(["Nested Loops (Inner Join)", "  Index Seek on orders.ix_orders_customer", "  Clustered Index Seek (Key lookup) on orders.PK__orders__3213E83F2768B444"]);
  expect([s.sql, s.cost]).toEqual(["select * from dbo.orders where customer_id = 42", 0.0146724]);
  const [, seek, lookup] = steps(s);
  expect([seek.kind, lookup.kind, lookup.runs]).toEqual(["seek", "lookup", 4]);
  expect(seek.code).toEqual([["Object", "[Billing].[dbo].[orders].[ix_orders_customer]"], ["Seek", "customer_id = (42)"], ["Output", "orders.id\norders.customer_id"]]);
  expect(seek.facts).toContainEqual(["Rows in the table", "212K"]);
  expect(seek.about).toBe("Goes straight to the rows it needs in an index.");
  expect(lookup.about).toBe("Fetches from the table the columns the index doesn’t have, one row at a time.");
  expect(lookup.facts.slice(-7)).toEqual([["Rebinds", "3.41668"], ["Rewinds", "0"], ["In order", "Yes"], ["Storage", "RowStore"], ["Parallel", "No"], ["Mode", "Row"], ["Step number", "3"]]);

  const [join] = read("ms-join.xml");
  expect(tree(join).slice(0, 3)).toEqual(["Parallelism (Gather Streams)", "  Sort", "    Hash Match (Inner Join)"]);
  // The scan of customers keeps every row it reads, so there's nothing to say about it.
  expect(flags(join)).toEqual(["medium Reads a whole table at 5"]);
  expect(join.indexes).toEqual([{ sql: "create index [ix_orders_status] on [dbo].[orders] ([status]) include ([customer_id], [total]);", impact: 34.0221 }]);

  const two = read("ms-two.xml");
  expect(two.map((x) => x.sql)).toEqual(["select count(*) from dbo.refunds", "delete from dbo.refunds where id = -1"]);
  expect(tree(two[1])).toEqual(["Clustered Index Delete (Delete) on refunds.PK__refunds__3213E83FBB06535B"]);
});

test("finds what makes a SQL Server statement slow", () => {
  const [convert] = read("ms-convert.xml");
  expect(flags(convert)).toEqual(["high Reads a whole table for a few rows at 0", "high Types don’t match at 0"]);
  expect(convert.flags[1].text).toBe("CONVERT_IMPLICIT(nchar(32),[Billing].[dbo].[shipments].[tracking],0)=[@1]: the column is converted for every row, so an index on it can’t be used to seek. Compare it with a value of the column’s own type.");
  expect(flags(read("ms-loop.xml")[0])).toEqual(["high Reads a whole table for a few rows at 2"]);

  // Run for real, only the scan was wrong about its rows: not the steps above it.
  const [actual] = read("ms-actual.xml");
  expect(steps(actual).map((x) => x.actual)).toEqual([undefined, 1, 0]);
  expect(flags(actual)).toEqual(["high Reads a whole table for a few rows at 2", "high Row estimate is far off at 2"]);
});

test("places a step's inputs to its right, without overlap", () => {
  // Limit, a loop under it, and the loop's two sides: one of three steps, one of two.
  const { cards, width, height } = place(read("pg-join.json")[0].root!);
  expect(cards.map((c) => [c.step.op, c.x, c.y, c.to?.step.op ?? null])).toEqual([
    ["Limit", 0, 0, null],
    ["Nested Loop", 240, 0, "Limit"],
    ["Gather Merge", 480, 0, "Nested Loop"],
    ["Sort", 720, 0, "Gather Merge"],
    ["Parallel Seq Scan", 960, 0, "Sort"],
    ["Memoize", 480, 104, "Nested Loop"],
    ["Index Scan", 720, 104, "Memoize"],
  ]);
  expect([width, height]).toEqual([1144, 192]);
  for (const name of Object.keys(samples)) {
    for (const s of read(name.replace("./planSamples/", ""))) {
      const at = s.root ? place(s.root).cards.map((c) => `${c.x},${c.y}`) : [];
      expect(new Set(at).size, name).toBe(at.length);
    }
  }
});

test("says so when the answer is no plan", () => {
  expect(() => readPlan("postgres", "not json")).toThrow("can’t be read as a plan");
  expect(() => readPlan("sqlserver", "<ShowPlanXML><BatchSequence>")).toThrow("It ends in the middle.");
  expect(() => readPlan("postgres", "[]")).toThrow("no plan");
  // A statement the server runs without a plan is still listed.
  expect(readPlan("sqlserver", `<ShowPlanXML><StmtSimple StatementText="set nocount on"/></ShowPlanXML>`)).toEqual([{ sql: "set nocount on", cost: 0, steps: 0, root: null, flags: [], indexes: [] }]);
});
