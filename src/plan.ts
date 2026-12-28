import type { Engine } from "./api";
import { bytes, count } from "./format";
import { readXml, type Xml } from "./xml";

// How a server would run a statement, read from what it tells: JSON from
// PostgreSQL's explain, XML from SQL Server's showplan. What to look for comes
// from NovaPad's plan preview (novapizza/novapad).

/** What a step does, for its icon. */
export type Kind = "scan" | "seek" | "lookup" | "join" | "sort" | "group" | "other";

/** One operation of a plan. */
export interface PlanStep {
  /** Its place in the statement's plan, counted from the top. */
  id: string;
  /** As the server names it: `Seq Scan`, `Clustered Index Seek`. */
  op: string;
  /** What the name leaves out: `Left join`, `Key lookup`, `SubPlan 1`. */
  detail?: string;
  kind: Kind;
  /** What such a step does, in a sentence. */
  about?: string;
  /** The table or index it reads. */
  on?: string;
  /** Rows it gives each time it runs, as the server expects. */
  rows: number;
  /** Rows it really gave each time, when the statement was run for the plan. */
  actual?: number;
  /** How often it runs. */
  runs: number;
  /** Its own cost, without that of its inputs. */
  cost: number;
  /** Its own cost as a part of all steps', 0 to 1. */
  share: number;
  /** What else the server says about it, as label and value. */
  facts: [string, string][];
  /** The conditions it works with, as caption and code. */
  code: [string, string][];
  /** The steps whose rows it takes. */
  inputs: PlanStep[];
}

/** Something in a plan that often makes a statement slow. */
export interface Flag {
  level: "high" | "medium";
  title: string;
  text: string;
  /** The step it's about. */
  step?: string;
}

/** An index the server would have used. Only SQL Server says so. */
export interface MissingIndex {
  sql: string;
  /** How much of the statement's cost the server expects it to save, 0 to 100. */
  impact: number | null;
}

export interface PlanStatement {
  sql: string;
  /** The server's own number for the whole statement. */
  cost: number;
  steps: number;
  /** null for a statement that needs no plan, like `set`. */
  root: PlanStep | null;
  flags: Flag[];
  indexes: MissingIndex[];
}

/** A scan of fewer rows isn't worth a word. */
const MANY = 10_000;
/** PostgreSQL doesn't say how many rows a scan reads, only what it costs. This
 *  is a table of about a thousand pages, or 8 MB. */
const BIG_SCAN_COST = 1000;

const num = (v: unknown): number => (typeof v === "number" ? v : Number(v) || 0);
const text = (v: unknown): string => (Array.isArray(v) ? v.join(", ") : v === undefined || v === null ? "" : String(v));
const whole = (n: number) => Math.max(1, Math.round(n));
const short = (n: number) => n.toLocaleString("en-US", { maximumSignificantDigits: 6 });
const pair = (label: string, value: string): [string, string][] => (value ? [[label, value]] : []);

/** The expected and the real row count, when they are far apart. */
function offBy(step: PlanStep, fix: string): Flag[] {
  if (step.actual === undefined) return [];
  const [less, more] = [Math.min(step.rows, step.actual), Math.max(step.rows, step.actual)];
  const times = more / Math.max(less, 1);
  if (times < 10 || more < 100) return [];
  return [{ level: times >= 100 ? "high" : "medium", title: "Row estimate is far off", text: `The server expected ${count(step.rows)} rows here and got ${count(step.actual)}. It picked the rest of the plan for the wrong amount. ${fix}`, step: step.id }];
}

/** A nested loop that runs its inner side very often. */
function manyLoops(step: PlanStep): Flag[] {
  const times = step.inputs[1]?.runs ?? 0;
  if (times <= MANY) return [];
  return [{ level: "medium", title: "A loop that runs very often", text: `The inner side runs ${count(times)} times, once for each row of the outer side. For this many rows a hash or merge join is usually faster: check that the row estimates are right.`, step: step.id }];
}

/** Sets each step's share and puts the worst flags first. */
function finish(sql: string, cost: number, root: PlanStep | null, flags: Flag[], indexes: MissingIndex[] = []): PlanStatement {
  const all: PlanStep[] = [];
  const collect = (s: PlanStep) => (all.push(s), s.inputs.forEach(collect));
  if (root) collect(root);
  // Of all own costs, not of the statement's: under a limit an input can cost more than the whole.
  const sum = all.reduce((a, s) => a + s.cost, 0);
  for (const s of all) s.share = sum > 0 ? s.cost / sum : 0;
  return { sql, cost, steps: all.length, root, flags: [...flags.filter((f) => f.level === "high"), ...flags.filter((f) => f.level !== "high")], indexes };
}

// PostgreSQL

type Json = Record<string, unknown>;

/** As `explain` writes it as text: `Parallel Seq Scan`, `Partial HashAggregate`. */
function postgresName(p: Json): string {
  const type = text(p["Node Type"]);
  let name = type === "Aggregate" ? ({ Hashed: "HashAggregate", Sorted: "GroupAggregate", Mixed: "MixedAggregate" }[text(p.Strategy)] ?? type) : type;
  const mode = text(p["Partial Mode"]);
  if (mode && mode !== "Simple") name = `${mode} ${name}`;
  if (p["Parallel Aware"] === true) name = `Parallel ${name}`;
  return text(p["Scan Direction"]) === "Backward" ? `${name} Backward` : name;
}

function postgresKind(type: string, p: Json): Kind {
  if (/^(Index|Index Only|Bitmap Index) Scan$/.test(type)) return p["Index Cond"] === undefined ? "scan" : "seek";
  if (type === "Bitmap Heap Scan" || type === "Tid Scan") return "seek";
  if (/Scan$/.test(type)) return "scan";
  if (/^(Nested Loop|Hash Join|Merge Join)$/.test(type)) return "join";
  if (/Sort$/.test(type)) return "sort";
  return /^(Aggregate|Group|WindowAgg|Unique)$/.test(type) ? "group" : "other";
}

const POSTGRES_ABOUT: Record<string, string> = {
  "Seq Scan": "Reads every row of the table.",
  "Index Scan": "Finds rows through an index, then fetches them from the table.",
  "Index Only Scan": "Answers from the index alone, without going to the table.",
  "Bitmap Index Scan": "Notes which pages of the table hold rows that match.",
  "Bitmap Heap Scan": "Reads the pages a bitmap index scan noted.",
  BitmapAnd: "Keeps the pages that all its inputs noted.",
  BitmapOr: "Keeps the pages that any of its inputs noted.",
  "Tid Scan": "Fetches rows by their place in the table.",
  "Nested Loop": "For each row of the outer input, runs the inner one.",
  "Hash Join": "Looks each row of the outer input up in a hash table of the inner one.",
  Hash: "Builds the hash table for a hash join.",
  "Merge Join": "Walks two inputs that are sorted the same way side by side.",
  Sort: "Puts the rows in order.",
  "Incremental Sort": "Sorts rows that already come partly in order.",
  Group: "Groups rows that already come in order.",
  Unique: "Drops repeated rows that come next to each other.",
  Limit: "Passes on only the first rows.",
  Materialize: "Keeps its input’s rows to read them again.",
  Memoize: "Remembers the inner side’s rows for values it has seen before.",
  Gather: "Brings the rows of the workers together.",
  "Gather Merge": "Brings the rows of the workers together and keeps their order.",
  Append: "Gives the rows of its inputs one after the other.",
  "Merge Append": "Gives the rows of its sorted inputs as one sorted stream.",
  Result: "Works values out without reading a table.",
  "CTE Scan": "Reads the rows of a with query.",
  "Subquery Scan": "Reads the rows of a subquery.",
  "Function Scan": "Reads the rows a function gives.",
  "Values Scan": "Makes rows from a list of values.",
  WindowAgg: "Works out window functions.",
  SetOp: "Works out an intersect or except.",
  LockRows: "Locks the rows it passes on.",
  ModifyTable: "Writes the change to the table.",
};

function postgresAbout(type: string, p: Json): string | undefined {
  if (type === "Aggregate") return { Hashed: "Groups rows with a hash table.", Sorted: "Groups rows that already come in order.", Mixed: "Groups rows in several ways at once." }[text(p.Strategy)] ?? "Works one row out of all its input.";
  return POSTGRES_ABOUT[type];
}

/** One on each line: a list of columns reads better that way. */
const lines = (v: unknown) => (Array.isArray(v) ? v.join("\n") : text(v));

const POSTGRES_CODE: [string, string][] = [["Index Cond", "Index condition"], ["Recheck Cond", "Recheck condition"], ["Filter", "Filter"], ["Hash Cond", "Hash condition"], ["Merge Cond", "Merge condition"], ["Join Filter", "Join filter"], ["Sort Key", "Sort key"], ["Group Key", "Group key"], ["Cache Key", "Cache key"], ["Output", "Output"]];

function postgres(input: string): PlanStatement[] {
  const parsed: unknown = JSON.parse(input);
  return (Array.isArray(parsed) ? parsed : [parsed]).flatMap((entry: Json | null) => {
    const top = entry?.Plan;
    if (!top || typeof top !== "object") return [];
    const flags: Flag[] = [];
    let n = 0;
    /** `runs` is how often the server expects to run it, `workers` whether it's under a gather, where several workers run it at once. Returns the step, and the cost of it and all under it over all those runs. */
    const build = (p: Json, runs: number, workers: boolean): [PlanStep, number] => {
      const id = String(n++);
      const type = text(p["Node Type"]);
      const rows = num(p["Plan Rows"]);
      const actual = typeof p["Actual Rows"] === "number" ? p["Actual Rows"] : undefined;
      const loops = typeof p["Actual Loops"] === "number" ? p["Actual Loops"] : runs;
      const total = num(p["Total Cost"]);
      const below = (Array.isArray(p.Plans) ? p.Plans : []) as Json[];
      const outer = num(below.find((c) => c["Parent Relationship"] === "Outer")?.["Plan Rows"]);
      const built = below.map((c) => {
        // The inner side of a nested loop runs once for each outer row, a subplan once for each row here unless it's kept in a hash table.
        const each = c["Parent Relationship"] === "SubPlan" ? (text(c["Subplan Name"]).startsWith("hashed") ? 1 : rows) : type === "Nested Loop" && c["Parent Relationship"] === "Inner" ? outer : 1;
        return build(c, whole(each) * runs, workers || /^Gather/.test(type));
      });
      const relation = text(p["Relation Name"]);
      const alias = text(p.Alias);
      const join = text(p["Join Type"]);
      const sorted = [text(p["Sort Method"]), p["Sort Space Used"] === undefined ? "" : `${bytes(num(p["Sort Space Used"]) * 1024)} ${text(p["Sort Space Type"]) === "Disk" ? "on disk" : "in memory"}`].filter(Boolean).join(", ");
      const step: PlanStep = {
        id,
        op: postgresName(p),
        detail: [join && join !== "Inner" ? `${join} join` : "", text(p["Subplan Name"])].filter(Boolean).join(", ") || undefined,
        kind: postgresKind(type, p),
        about: postgresAbout(type, p),
        on: (relation ? (alias && alias !== relation ? `${relation} ${alias}` : relation) : text(p["Index Name"]) || text(p["CTE Name"]) || text(p["Function Name"])) || undefined,
        rows,
        actual,
        runs: loops,
        // The server's cost of a step is for one run. Counted over all runs, the
        // lookups a loop makes show up where they happen, not in the loop.
        cost: Math.max(0, total * runs - built.reduce((a, [, t]) => a + t, 0)),
        share: 0,
        facts: [
          ...pair("Cost, first row to last", `${short(num(p["Startup Cost"]))} to ${short(total)}`),
          ...pair("Index", relation ? text(p["Index Name"]) : ""),
          ...pair("Row width", p["Plan Width"] === undefined ? "" : `${num(p["Plan Width"])} bytes`),
          ...pair("Direction", text(p["Scan Direction"])),
          // Each row of the outer side meets at most one of the inner side, so the join can stop looking there.
          ...pair("Inner side is unique", p["Inner Unique"] === undefined ? "" : p["Inner Unique"] === true ? "Yes" : "No"),
          ...pair("Time each run", p["Actual Total Time"] === undefined ? "" : `${short(num(p["Actual Total Time"]))} ms`),
          ...pair("Rows the filter removed", p["Rows Removed by Filter"] === undefined ? "" : count(num(p["Rows Removed by Filter"]))),
          ...pair("Sorted", sorted),
          ...pair("Hash batches", text(p["Hash Batches"])),
          ...pair("Heap fetches", text(p["Heap Fetches"])),
          ...pair("Parallel", workers ? "Yes" : "No"),
          ...pair("Workers", p["Workers Planned"] === undefined ? "" : p["Workers Launched"] === undefined ? `${num(p["Workers Planned"])} planned` : `${num(p["Workers Launched"])} of ${num(p["Workers Planned"])} planned`),
          ...pair("Blocks read, from cache", p["Shared Read Blocks"] === undefined ? "" : `${count(num(p["Shared Read Blocks"]))}, ${count(num(p["Shared Hit Blocks"]))}`),
        ],
        code: [...pair("Object", relation && p.Schema !== undefined ? `${text(p.Schema)}.${relation}` : ""), ...POSTGRES_CODE.flatMap(([key, caption]) => pair(caption, key === "Output" ? lines(p[key]) : text(p[key])))],
        inputs: built.map(([s]) => s),
      };

      const table = relation || "the table";
      if (type === "Seq Scan" && p.Filter !== undefined) {
        const removed = num(p["Rows Removed by Filter"]);
        if (actual !== undefined && removed >= MANY && removed >= 10 * Math.max(actual, 1)) {
          flags.push({ level: "high", title: "Reads a whole table for a few rows", text: `It read ${count(removed + actual)} rows of ${table} and kept ${count(actual)}. An index on what the filter compares would take it straight to them.`, step: id });
        } else if (actual === undefined && total >= BIG_SCAN_COST) {
          flags.push({ level: "medium", title: "Reads a whole table", text: `It reads all of ${table} and keeps the rows that pass the filter, ${count(rows)} as the server expects. If that’s a small part of the table, an index on what the filter compares would help.`, step: id });
        }
      }
      if (text(p["Sort Space Type"]) === "Disk") flags.push({ level: "medium", title: "Sorted on disk", text: `This sort didn’t fit in memory and used ${bytes(num(p["Sort Space Used"]) * 1024)} on disk. A higher work_mem keeps it in memory, and so does sorting fewer or narrower rows.`, step: id });
      if (type === "Hash" && num(p["Hash Batches"]) > 1) flags.push({ level: "medium", title: "Hash table went to disk", text: `The hash table didn’t fit in memory and was split in ${count(num(p["Hash Batches"]))} parts on disk. A higher work_mem keeps it in memory.`, step: id });
      flags.push(...offBy(step, `Its statistics may be old: analyze ${table === "the table" ? "the tables" : table}.`));
      if (type === "Nested Loop") flags.push(...manyLoops(step));
      return [step, total * runs];
    };
    const [root, cost] = build(top as Json, 1, false);
    return [finish(text(entry?.["Query Text"]), cost, root, flags)];
  });
}

// SQL Server

/** `[dbo]` without its brackets. */
const bare = (name: string) => name.replace(/^\[|\]$/g, "");
const yes = (attr: string | undefined) => attr === "1" || attr === "true";
/** Not what the operator itself is. */
const BESIDE = new Set(["OutputList", "Warnings", "MemoryFractions", "RunTimeInformation", "RunTimePartitionSummary", "InternalInfo"]);
const COMPARE: Record<string, string> = { EQ: "=", GT: ">", GE: ">=", LT: "<", LE: "<=" };

function sqlServerKind(op: string, logical: string, lookup: boolean): Kind {
  if (lookup || /Lookup/.test(op)) return "lookup";
  if (/Seek/.test(op)) return "seek";
  if (/Scan/.test(op)) return "scan";
  if (/^(Nested Loops|Merge Join|Adaptive Join)$/.test(op) || (op === "Hash Match" && /Join/.test(logical))) return "join";
  if (/Sort/.test(op)) return "sort";
  return /Aggregate/.test(op + logical) ? "group" : "other";
}

const SQL_SERVER_ABOUT: Record<string, string> = {
  "Table Scan": "Reads every row of a table that has no clustered index.",
  "Clustered Index Scan": "Reads every row of the table, in the order of its clustered index.",
  "Clustered Index Seek": "Goes straight to the rows it needs in the table’s clustered index.",
  "Index Scan": "Reads a whole index.",
  "Index Seek": "Goes straight to the rows it needs in an index.",
  "Columnstore Index Scan": "Reads the columns it needs from a columnstore index.",
  "Key Lookup": "Fetches from the table the columns the index doesn’t have, one row at a time.",
  "RID Lookup": "Fetches a row by its place in a table that has no clustered index.",
  "Nested Loops": "For each row of the top input, looks for the rows that match in the bottom one.",
  "Merge Join": "Walks two inputs that are sorted the same way side by side.",
  "Adaptive Join": "Picks a hash join or nested loops once it sees how many rows come in.",
  Sort: "Puts the rows in order.",
  Top: "Passes on only the first rows.",
  "Stream Aggregate": "Groups rows that already come in order.",
  "Compute Scalar": "Works a value out for each row.",
  Filter: "Keeps the rows that pass a condition.",
  Concatenation: "Gives the rows of its inputs one after the other.",
  "Constant Scan": "Makes rows from fixed values.",
  "Table Spool": "Keeps rows in tempdb to read them again.",
  "Index Spool": "Keeps rows in a temporary index to seek in them again.",
  "Row Count Spool": "Counts its input’s rows once, to answer again without reading them.",
  "Window Spool": "Keeps the rows each window function needs.",
  Segment: "Marks where each group of rows starts.",
  "Sequence Project": "Works out row numbers and ranks.",
  "Window Aggregate": "Works out window functions over batches of rows.",
  Bitmap: "Builds a filter that drops rows early that can’t match.",
  "Table-valued function": "Reads the rows a function gives.",
  Assert: "Checks a rule, such as a constraint, and stops the statement when a row breaks it.",
  "Gather Streams": "Brings the rows of several threads together into one stream.",
  "Distribute Streams": "Hands the rows of one stream out to several threads.",
  "Repartition Streams": "Hands the rows of several threads out again among them.",
};

function sqlServerAbout(op: string, logical: string, lookup: boolean): string | undefined {
  if (lookup) return SQL_SERVER_ABOUT["Key Lookup"];
  if (op === "Hash Match") return /Aggregate/.test(logical) ? "Groups rows with a hash table." : "Builds a hash table from the top input and looks each row of the bottom one up in it.";
  if (/ (Insert|Update|Delete|Merge)$/.test(op)) return "Writes the change to the table or index.";
  return SQL_SERVER_ABOUT[op] ?? SQL_SERVER_ABOUT[logical];
}

function sqlServerStatement(statement: Xml, plan: Xml | undefined): PlanStatement {
  const flags: Flag[] = [];
  /** The conditions of each step, to find the one a conversion is in. */
  const conditions = new Map<string, string>();
  let n = 0;
  const build = (relOp: Xml): [PlanStep, number] => {
    const id = String(n++);
    // What belongs to this operator, and the operators it takes rows from. An
    // operator's inputs are inside it, so everything is looked for up to them.
    const mine: Xml[] = [];
    const below: Xml[] = [];
    const walk = (el: Xml) => el.children.forEach((c) => (c.name === "RelOp" ? below.push(c) : (mine.push(c), walk(c))));
    walk(relOp);
    const a = relOp.attrs;
    const body = relOp.children.find((c) => !BESIDE.has(c.name) && c.name !== "RelOp");
    const lookup = yes(body?.attrs.Lookup);
    const logical = a.LogicalOp ?? "";
    const object = mine.find((e) => e.name === "Object" && e.attrs.Table)?.attrs;
    const rows = num(a.EstimateRows);
    const total = num(a.EstimatedTotalSubtreeCost);
    const ran = mine.filter((e) => e.name === "RunTimeCountersPerThread" && e.attrs.ActualRows !== undefined);
    const times = ran.reduce((sum, e) => sum + num(e.attrs.ActualExecutions), 0);
    const read = a.EstimatedRowsRead ?? body?.attrs.EstimatedRowsRead;
    const predicate = mine.find((e) => e.name === "Predicate")?.children[0]?.attrs.ScalarString ?? "";
    const seek = mine.filter((e) => e.attrs.ScanType !== undefined).map((range) => {
      const column = range.children.find((c) => c.name === "RangeColumns")?.children.map((c) => c.attrs.Column).join(", ");
      const value = range.children.find((c) => c.name === "RangeExpressions")?.children.map((c) => c.attrs.ScalarString).join(", ");
      return `${column} ${COMPARE[range.attrs.ScanType] ?? range.attrs.ScanType} ${value}`;
    }).join(" and ");
    const built = below.map(build);
    const step: PlanStep = {
      id,
      op: a.PhysicalOp || logical,
      detail: lookup ? "Key lookup" : logical && logical !== a.PhysicalOp ? logical : undefined,
      kind: sqlServerKind(a.PhysicalOp ?? "", logical, lookup),
      about: sqlServerAbout(a.PhysicalOp ?? "", logical, lookup),
      on: object && [object.Table, object.Index].filter(Boolean).map(bare).join("."),
      rows,
      actual: ran.length ? ran.reduce((sum, e) => sum + num(e.attrs.ActualRows), 0) / Math.max(times, 1) : undefined,
      runs: ran.length ? Math.max(times, 1) : whole(num(a.EstimateRebinds) + num(a.EstimateRewinds) + 1),
      cost: Math.max(0, total - built.reduce((sum, [, t]) => sum + t, 0)),
      share: 0,
      facts: [
        ...pair("Cost with its inputs", short(total)),
        ...pair("Cost of I/O, of CPU", a.EstimateIO === undefined ? "" : `${short(num(a.EstimateIO))}, ${short(num(a.EstimateCPU))}`),
        ...pair("Rows to read", read === undefined ? "" : count(num(read))),
        ...pair("Rows in the table", a.TableCardinality === undefined ? "" : count(num(a.TableCardinality))),
        ...pair("Row size", a.AvgRowSize === undefined ? "" : `${num(a.AvgRowSize)} bytes`),
        ...pair("Rebinds", a.EstimateRebinds === undefined ? "" : short(num(a.EstimateRebinds))),
        ...pair("Rewinds", a.EstimateRewinds === undefined ? "" : short(num(a.EstimateRewinds))),
        ...pair("In order", body?.attrs.Ordered === undefined ? "" : yes(body.attrs.Ordered) ? "Yes" : "No"),
        ...pair("Storage", body?.attrs.Storage ?? object?.Storage ?? ""),
        ...pair("Parallel", a.Parallel === undefined ? "" : yes(a.Parallel) ? "Yes" : "No"),
        ...pair("Mode", a.EstimatedExecutionMode ?? ""),
        // The server's own number for it, to find it in another tool.
        ...pair("Step number", a.NodeId ?? ""),
      ],
      code: [
        ...pair("Object", object ? [object.Database, object.Schema, object.Table, object.Index].filter(Boolean).join(".") : ""),
        ...pair("Seek", seek),
        ...pair("Predicate", predicate),
        ...pair("Output", relOp.children.find((c) => c.name === "OutputList")?.children.map((c) => [c.attrs.Table, c.attrs.Column].filter(Boolean).map(bare).join(".")).join("\n") ?? ""),
      ],
      inputs: built.map(([s]) => s),
    };
    conditions.set(id, `${seek} ${predicate}`);

    const table = object ? bare(object.Table) : "the table";
    // Only when the predicate drops at least half: one that keeps the rows needs them all.
    if (step.kind === "scan" && predicate && num(read) >= MANY && rows * 2 <= num(read)) {
      flags.push({ level: rows * 10 <= num(read) ? "high" : "medium", title: rows * 10 <= num(read) ? "Reads a whole table for a few rows" : "Reads a whole table", text: `It reads ${count(num(read))} rows of ${table} to keep ${count(rows)}. Nothing lets it seek: an index on what the predicate compares would.`, step: id });
    }
    if (step.kind === "lookup" && step.runs >= 100) {
      flags.push({ level: step.runs >= MANY ? "high" : "medium", title: "Goes back to the table for each row", text: `It looks ${count(step.runs)} rows up in ${table} for columns the index doesn’t have. An index that includes those columns saves the trips.`, step: id });
    }
    for (const w of mine.filter((e) => e.name === "Warnings")) {
      if (yes(w.attrs.NoJoinPredicate)) flags.push({ level: "high", title: "Join without a condition", text: "Every row of one side meets every row of the other. A join condition is probably missing.", step: id });
      if (yes(w.attrs.SpillToTempDb) || w.children.some((c) => /Spill/.test(c.name))) flags.push({ level: "medium", title: "Spilled to tempdb", text: `${step.op} didn’t fit in the memory it was given and went on in tempdb. The row estimates it was sized for may be off.`, step: id });
      const blind = w.children.filter((c) => c.name === "ColumnsWithNoStatistics").flatMap((c) => c.children.map((x) => [x.attrs.Table, x.attrs.Column].filter(Boolean).map(bare).join(".")));
      if (blind.length) flags.push({ level: "medium", title: "No statistics", text: `The server has no statistics on ${blind.join(", ")}, so its row counts there are guesses.`, step: id });
    }
    flags.push(...offBy(step, `Its statistics may be old: update statistics on ${table === "the table" ? "the tables" : table}.`));
    if (a.PhysicalOp === "Nested Loops") flags.push(...manyLoops(step));
    return [step, total];
  };

  const top = plan?.children.find((c) => c.name === "RelOp");
  const root = top ? build(top)[0] : null;
  // The server says itself which conversions change the plan.
  const converts = plan?.children.filter((c) => c.name === "Warnings").flatMap((w) => w.children.filter((c) => c.name === "PlanAffectingConvert")) ?? [];
  for (const expression of new Set(converts.map((c) => c.attrs.Expression ?? ""))) {
    const seeks = converts.some((c) => c.attrs.Expression === expression && c.attrs.ConvertIssue === "Seek Plan");
    const step = [...conditions].find(([, c]) => c.includes(expression))?.[0];
    flags.push({ level: seeks ? "high" : "medium", title: "Types don’t match", text: `${expression}: the column is converted for every row, ${seeks ? "so an index on it can’t be used to seek" : "so the server guesses how many rows match"}. Compare it with a value of the column’s own type.`, step });
  }
  const indexes = plan?.children.filter((c) => c.name === "MissingIndexes").flatMap((m) => m.children).flatMap((group) => group.children.filter((c) => c.name === "MissingIndex").map((index): MissingIndex => {
    const columns = (usage: string[]) => index.children.filter((c) => usage.includes(c.attrs.Usage)).flatMap((c) => c.children.map((x) => x.attrs.Name));
    const keys = columns(["EQUALITY", "INEQUALITY"]);
    const include = columns(["INCLUDE"]);
    const name = `ix_${[index.attrs.Table, ...keys].map(bare).join("_")}`.slice(0, 120);
    return { sql: `create index [${name}] on ${index.attrs.Schema}.${index.attrs.Table} (${keys.join(", ")})${include.length ? ` include (${include.join(", ")})` : ""};`, impact: group.attrs.Impact === undefined ? null : num(group.attrs.Impact) };
  })) ?? [];
  return finish((statement.attrs.StatementText ?? "").replace(/^[\s;]+/, "").trim(), num(statement.attrs.StatementSubTreeCost), root, flags, indexes);
}

function sqlServer(input: string): PlanStatement[] {
  const found: PlanStatement[] = [];
  /** The plan of a statement, not that of one inside it. */
  const planOf = (el: Xml): Xml | undefined => el.children.find((c) => c.name === "QueryPlan") ?? el.children.filter((c) => c.attrs.StatementText === undefined).map(planOf).find(Boolean);
  const visit = (el: Xml) => {
    if (el.attrs.StatementText !== undefined) {
      const plan = planOf(el);
      if (plan || el.attrs.StatementText.trim()) found.push(sqlServerStatement(el, plan));
    }
    if (el.name !== "QueryPlan") el.children.forEach(visit);
  };
  readXml(input).forEach(visit);
  return found;
}

/** Reads what the server answered when asked for a plan. Throws when that isn't one. */
export function readPlan(engine: Engine, input: string): PlanStatement[] {
  let plan: PlanStatement[];
  try {
    plan = engine === "sqlserver" ? sqlServer(input) : postgres(input);
  } catch (e) {
    throw new Error(`The server’s answer can’t be read as a plan. ${e instanceof Error ? e.message : String(e)}`);
  }
  if (!plan.length) throw new Error("The server gave no plan for this.");
  return plan;
}
