import type { Engine } from "./api";
import type { Column, Link, Row, Schema, Table } from "./sqlApi";

export interface Range {
  from: number;
  to: number;
}

/** The schema whose tables need no prefix. */
export const mainSchema = (engine: Engine) => (engine === "sqlserver" ? "dbo" : "public");

interface Parts {
  statements: Range[];
  /** On SQL Server, what stands between two lines with GO. */
  batches: Range[];
  /** Comments between statements, and lines that are for psql or sqlcmd. */
  asides: Range[];
  /** Of the asides, the lines for psql, and the GO that repeats a batch. */
  commands: Range[];
}

/** The statements in a text, without the semicolons that end them. On SQL
 *  Server, lines with GO end a batch. A batch that declares variables or holds
 *  blocks stays whole: its parts mean nothing alone. */
export const statements = (text: string, engine: Engine = "postgres"): Range[] => split(text, engine).statements;

function split(text: string, engine: Engine): Parts {
  const ms = engine === "sqlserver";
  const batches: Range[] = [];
  const asides: Range[] = [];
  const commands: Range[] = [];
  let batch = 0; // where in `out` the current batch begins
  let body = 0; // how many `end`s a function's `begin atomic` still waits for
  let words: string[] = [];
  const out: Range[] = [];
  let start = -1; // where the statement's first real character is
  let end = 0;
  let i = 0;
  const skipTo = (close: string, at: number) => {
    const e = text.indexOf(close, at);
    return e < 0 ? text.length : e + close.length;
  };
  const finish = () => {
    if (start >= 0) out.push({ from: start, to: end });
    start = -1;
    body = 0;
  };
  const finishBatch = () => {
    finish();
    if (out.length > batch) batches.push({ from: out[batch].from, to: out.at(-1)!.to });
    if (ms && out.length - batch > 1 && isWhole(words)) out.splice(batch, out.length, { from: out[batch].from, to: out.at(-1)!.to });
    batch = out.length;
    words = [];
  };
  while (i < text.length) {
    const c = text[i];
    const go = ms && (i === 0 || text[i - 1] === "\n") ? /^[^\S\n]*go(?:[^\S\n]+\d+)?[^\S\n]*(?:--.*)?(?:\n|$)/i.exec(text.slice(i, i + 200)) : null;
    if (go) {
      finishBatch();
      const line = { from: i, to: i + go[0].trimEnd().length };
      asides.push(line);
      if (/^\s*go\s+(?!0*1\b)\d/i.test(go[0])) commands.push(line);
      i += go[0].length;
    } else if (!ms && c === "\\" && start < 0) {
      // A line for psql, like \echo. It has no semicolon, and quotes in it needn't match.
      const e = text.slice(i).search(/[\n\r]/);
      const line = { from: i, to: e < 0 ? text.length : i + e };
      asides.push(line);
      commands.push(line);
      i = line.to;
    } else if (/\s/.test(c)) i++;
    else if (text.startsWith("--", i)) {
      const from = i;
      const e = text.slice(i).search(/[\n\r]/);
      i = e < 0 ? text.length : i + e;
      if (start < 0) asides.push({ from, to: i });
    }
    else if (text.startsWith("/*", i)) {
      const from = i;
      // PostgreSQL's comments nest.
      let depth = 1;
      for (i += 2; i < text.length && depth > 0; i++) {
        if (text.startsWith("/*", i)) depth++, i++;
        else if (text.startsWith("*/", i)) depth--, i++;
      }
      if (start < 0) asides.push({ from, to: i });
    } else if (c === ";") {
      if (!body) finish();
      i++;
    } else {
      if (start < 0) start = i;
      const dollar = !ms && c === "$" ? /^\$(?:[A-Za-z_\u0080-\uffff][\w\u0080-\uffff]*)?\$/.exec(text.slice(i, i + 80)) : null;
      if (dollar) i = skipTo(dollar[0], i + dollar[0].length);
      else if (ms && c === "[") {
        // Doubled, the bracket stands for itself.
        i = skipTo("]", i + 1);
        while (text[i] === "]") i = skipTo("]", i + 1);
      } else if (c === '"') i = skipTo('"', i + 1);
      else if (c === "'") i = skipTo("'", i + 1);
      else if (/[\w\u0080-\uffff]/.test(c)) {
        const word = /^[\w$\u0080-\uffff]+/.exec(text.slice(i))![0];
        i += word.length;
        const lower = word.toLowerCase();
        // PostgreSQL's functions can hold statements without quotes around them.
        if (!ms && (body ? lower === "case" : lower === "atomic" && words.at(-1) === "begin")) body++;
        else if (body && lower === "end") body--;
        words.push(lower);
        // In E'…' a backslash can hide a quote.
        if (!ms && /^e$/i.test(word) && text[i] === "'") {
          for (i++; i < text.length && text[i] !== "'"; i++) if (text[i] === "\\") i++;
          i = Math.min(i + 1, text.length);
        }
      } else i++;
      end = i;
    }
  }
  finishBatch();
  return { statements: out, batches, asides, commands };
}

/** What only changes how psql shows things, or stops at an error, as a script does here anyway. */
const HARMLESS = /^\\(?:(?:echo|qecho|warn|timing|pset|x|a|t|restrict|unrestrict)(?!\S)|set\s+(?:ON_ERROR_STOP|QUIET|VERBOSITY|ECHO)\b)/;

/** What to send to the server one after the other to run a whole text: its
 *  statements, or on SQL Server its batches, which keep `@@rowcount` and the
 *  like. `refused` is the first line that asks for what isn't done here, so
 *  leaving it out would change what the script does. */
export function script(text: string, engine: Engine): { ranges: Range[]; refused?: Range } {
  const { statements, batches, commands } = split(text, engine);
  return { ranges: engine === "sqlserver" ? batches : statements, refused: commands.find((c) => !HARMLESS.test(text.slice(c.from, c.to))) };
}

const OBJECT = /^(table|view|procedure|proc|function|trigger|index|schema|type|user|role|database|constraint|column|sequence|synonym|statistics)$/;
/** Whether a SQL Server batch only works as a whole. */
const isWhole = (words: string[]) =>
  words.some((w, i) => {
    const next = words[i + 1] ?? "";
    if (w === "declare" || w === "while") return true;
    if (w === "begin") return !/^(tran|transaction|distributed)$/.test(next);
    // Not the one in `drop table if exists`.
    if (w === "if") return !OBJECT.test(words[i - 1] ?? "");
    if (w === "create" || w === "alter") return /^(proc|procedure|function|trigger)$/.test(next === "or" ? (words[i + 3] ?? "") : next);
    return false;
  });

/** The statement the cursor is in, or just behind. A comment on lines of its
 *  own goes with the statement below it. */
export const statementAt = (text: string, at: number, engine: Engine = "postgres"): Range | undefined => {
  const { statements: all, asides } = split(text, engine);
  const next = all.findIndex((s) => s.from > at);
  if (next < 1) return next ? all.at(-1) : all[0];
  const before = all[next - 1];
  const aside = asides.find((a) => a.from <= at && at <= a.to);
  return aside && at > before.to && text.slice(before.to, aside.from).includes("\n") ? all[next] : before;
};

/** The start of a statement on one line, to tell results apart. */
export const brief = (sql: string) => sql.slice(0, 400).replace(/--.*|\/\*[^]*?\*\//g, " ").replace(/\s+/g, " ").trim().slice(0, 60);

/** The server counts characters from 1, JavaScript counts UTF-16 units from 0. */
export const offsetOf = (sql: string, position: number) => [...sql].slice(0, position - 1).join("").length;

const RESERVED = new Set("all analyse analyze and any array as asc asymmetric authorization binary both case cast check collate collation column concurrently constraint create cross current_catalog current_date current_role current_schema current_time current_timestamp current_user default deferrable desc distinct do else end except false fetch for foreign freeze from full grant group having ilike in initially inner intersect into is isnull join lateral leading left like limit localtime localtimestamp natural not notnull null offset on only or order outer overlaps placing primary references returning right select session_user similar some symmetric system_user table tablesample then to trailing true union unique user using variadic verbose when where window with".split(" "));
const RESERVED_MS = new Set("add all alter and any as asc authorization backup begin between break browse bulk by cascade case check checkpoint close clustered coalesce collate column commit compute constraint contains containstable continue convert create cross current current_date current_time current_timestamp current_user cursor database dbcc deallocate declare default delete deny desc disk distinct distributed double drop dump else end errlvl escape except exec execute exists exit external fetch file fillfactor for foreign freetext freetexttable from full function goto grant group having holdlock identity identity_insert identitycol if in index inner insert intersect into is join key kill left like lineno load merge national nocheck nonclustered not null nullif of off offsets on open opendatasource openquery openrowset openxml option or order outer over percent pivot plan precision primary print proc procedure public raiserror read readtext reconfigure references replication restore restrict return revert revoke right rollback rowcount rowguidcol rule save schema securityaudit select semantickeyphrasetable session_user set setuser shutdown some statistics system_user table tablesample textsize then to top tran transaction trigger truncate try_convert tsequal union unique unpivot update updatetext use user values varying view waitfor when where while with within writetext".split(" "));
export function ident(name: string, engine: Engine = "postgres") {
  if (engine === "sqlserver") return /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) && !RESERVED_MS.has(name.toLowerCase()) ? name : `[${name.replaceAll("]", "]]")}]`;
  return /^[a-z_][a-z0-9_]*$/.test(name) && !RESERVED.has(name) ? name : `"${name.replaceAll('"', '""')}"`;
}
export const tableName = (t: Table, engine: Engine = "postgres") => (t.schema === mainSchema(engine) ? ident(t.name, engine) : `${ident(t.schema, engine)}.${ident(t.name, engine)}`);
/** A look at a table's first rows. */
export const firstRows = (t: Table, engine: Engine) => (engine === "sqlserver" ? `select top (100) *\nfrom ${tableName(t, engine)}` : `select *\nfrom ${tableName(t, engine)}\nlimit 100`);
function literal(value: string, type: string, engine: Engine) {
  if (/^(small|big|tiny)?int|^numeric|^decimal|^real|^double|^float|money$/.test(type) && /^-?\d+(\.\d+)?$/.test(value)) return value;
  if (engine === "sqlserver" && /binary|^timestamp/.test(type) && /^0x[0-9A-F]*$/i.test(value)) return value;
  // Without the N, letters outside the server's own code page would be lost.
  return `${engine === "sqlserver" && /^n/.test(type) ? "N" : ""}'${value.replaceAll("'", "''")}'`;
}

/** One stop on a walk through the data: a row, by its key. */
export interface Step {
  table: number;
  columns: number[];
  values: string[];
  /** How we got here from the stop before. `back` goes from a row to one that points at it. */
  via: { link: Link; back: boolean } | null;
}

export const sameStep = (a: Step, b: Step) => a.table === b.table && a.columns.join() === b.columns.join() && a.values.join("\0") === b.values.join("\0");

/** Where a result's column leads. `cells` are the result columns that hold the key. */
export interface Way {
  table: number;
  columns: number[];
  cells: number[];
  link: Link | null;
}

const byId = (schema: Schema, id: number) => schema.tables.find((t) => t.id === id);

/** For every column of a result: the row its values point at, if there is one. */
export function ways(columns: Column[], schema: Schema): (Way | null)[] {
  /** The result columns with these columns of a table. With the table in the
   *  result twice there's no telling which belong together. */
  const cells = (table: number, nums: number[], own: number) => {
    if (nums.length === 1) return [own];
    const found = nums.map((n) => columns.flatMap((c, i) => (c.table === table && c.num === n ? [i] : [])));
    return found.every((f) => f.length === 1) ? found.map((f) => f[0]) : null;
  };
  return columns.map((c, i) => {
    const t = c.table === null ? undefined : byId(schema, c.table);
    if (!t || c.num === null) return null;
    if (t.key.length === 1 && t.key[0] === c.num) return { table: t.id, columns: t.key, cells: [i], link: null };
    for (const link of schema.links) {
      if (link.from !== t.id || !link.fromColumns.includes(c.num)) continue;
      const at = cells(t.id, link.fromColumns, i);
      if (at) return { table: link.to, columns: link.toColumns, cells: at, link };
    }
    return null;
  });
}

/** The walk that starts at a cell: from its own row, when the result says which that is. */
export function startAt(way: Way, column: number, columns: Column[], row: Row, schema: Schema): Step[] | null {
  const take = (cells: number[]) => {
    const v = cells.map((i) => row[i]);
    return v.every((x) => x !== null) ? v : null;
  };
  const values = take(way.cells);
  if (!values) return null;
  const target: Step = { table: way.table, columns: way.columns, values, via: null };
  if (!way.link) return [target];
  const own = byId(schema, way.link.from);
  const cells = own?.key.map((n) => columns.flatMap((c, i) => (c.table === own.id && c.num === n ? [i] : [])));
  // Twice in the result: can't tell whose key it is.
  if (!own || !cells?.length || !cells.every((c) => c.length === 1) || columns.filter((c) => c.table === own.id && c.num === columns[column].num).length > 1) return [target];
  const key = take(cells.map((c) => c[0]));
  return key ? [{ table: own.id, columns: own.key, values: key, via: null }, { ...target, via: { link: way.link, back: false } }] : [target];
}

/** The same walk as one query. */
export function trailSql(steps: Step[], schema: Schema, engine: Engine = "postgres"): string {
  if (!steps.length) return "";
  const name = (t: number, num: number) => ident(byId(schema, t)?.columns.find((c) => c.num === num)?.name ?? "?", engine);
  const from = (t: Table | undefined) => (t ? tableName(t, engine) : "?");
  const lines = [`select t${steps.length}.*`];
  const where: string[] = [];
  steps.forEach((s, i) => {
    const t = byId(schema, s.table);
    const me = `t${i + 1}`;
    if (s.via) {
      const { link, back } = s.via;
      const [mine, theirs] = back ? [link.fromColumns, link.toColumns] : [link.toColumns, link.fromColumns];
      lines.push(`join ${from(t)} ${me} on ${mine.map((n, k) => `${me}.${name(s.table, n)} = t${i}.${name(steps[i - 1].table, theirs[k])}`).join(" and ")}`);
    } else lines.push(`from ${from(t)} ${me}`);
    // Following a foreign key leads to one row. The other way there can be many.
    if (!s.via || s.via.back) s.columns.forEach((n, k) => where.push(`${me}.${name(s.table, n)} = ${literal(s.values[k], t?.columns.find((c) => c.num === n)?.type ?? "text", engine)}`));
  });
  return [...lines, `where ${where.join("\n  and ")}`].join("\n");
}

/** The column that says what a row is, to show beside its id. */
export function nameColumn(t: Table | undefined) {
  const texts = t?.columns.filter((c) => /^(text|n?varchar|n?char|citext)/.test(c.type)) ?? [];
  for (const wanted of [/^(name|title|label)$/i, /^(full_?|display_?|user_?)name$/i, /_(name|title)$/i, /^(email|sku|code|slug)$/i]) {
    const c = texts.find((x) => wanted.test(x.name));
    if (c) return c;
  }
}

/** A row in a few words, without the columns the reader already knows. */
export function describe(t: Table, row: Row, known: number[]): string {
  const at = (num: number) => row[t.columns.findIndex((c) => c.num === num)];
  const named = nameColumn(t);
  const key = t.key.filter((n) => !known.includes(n));
  const rest = t.columns.filter((c) => !t.key.includes(c.num) && !known.includes(c.num)).slice(0, 2);
  const parts = named && !known.includes(named.num) ? [...key.map(at), at(named.num)] : [...key.map(at), ...rest.map((c) => (at(c.num) === null ? null : key.length ? at(c.num) : `${c.name} ${at(c.num)}`))];
  return parts.filter((p) => p !== null && p !== undefined).map((p) => p.slice(0, 60)).join(", ");
}

/** Row numbers in the order to show them. */
export function arrange(rows: Row[], columns: Column[], filter: string, sort: { column: number; down: boolean } | null): number[] {
  const q = filter.trim().toLowerCase();
  const out: number[] = [];
  rows.forEach((r, i) => (!q || r.some((v) => v?.toLowerCase().includes(q))) && out.push(i));
  if (!sort) return out;
  const { column, down } = sort;
  const compare = columns[column]?.numeric ? (a: string, b: string) => Number(a) - Number(b) || 0 : (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
  // Empty values stay at the end either way.
  return out.sort((x, y) => {
    const [a, b] = [rows[x][column], rows[y][column]];
    if (a === null || b === null) return a === b ? x - y : a === null ? 1 : -1;
    return (down ? -1 : 1) * compare(a, b) || x - y;
  });
}

export const took = (ms: number) => (ms >= 1000 ? `${(ms / 1000).toFixed(1)} s` : ms >= 10 ? `${Math.round(ms)} ms` : `${ms.toFixed(1)} ms`);
export const plural = (n: number) => `${n.toLocaleString("en-US")} ${n === 1 ? "row" : "rows"}`;
export function outcomeText(sql: string, o: { rows: number; elapsedMs: number; truncated: boolean }, hasColumns: boolean) {
  if (o.truncated) return `First ${plural(o.rows)} in ${took(o.elapsedMs)}`;
  if (hasColumns) return `${plural(o.rows)} in ${took(o.elapsedMs)}`;
  return /^\s*(insert|update|delete|merge|with)\b/i.test(sql) || o.rows > 0 ? `${plural(o.rows)} changed in ${took(o.elapsedMs)}` : `Done in ${took(o.elapsedMs)}`;
}

/** Wider values push their own line out instead of padding all the others. */
const WIDEST = 80;
const LONGEST = 2000;
const plain = (v: string | null) => (v === null ? "NULL" : v.slice(0, LONGEST).replace(/\r?\n|\r/g, "↵").replaceAll("\t", " "));
/** How many characters each column takes as text. */
export function rawWidths(columns: Column[], rows: Row[]): number[] {
  const widths = columns.map((c) => Math.min(WIDEST, c.name.length));
  for (const r of rows) for (let i = 0; i < widths.length; i++) if (widths[i] < WIDEST) widths[i] = Math.min(WIDEST, Math.max(widths[i], r[i]?.length ?? 4));
  return widths;
}
export function rawLine(row: Row, columns: Column[], widths: number[]): string {
  let out = "";
  for (let i = 0; i < row.length && out.length < 20_000; i++) out += (i ? " | " : "") + (columns[i].numeric ? plain(row[i]).padStart(widths[i]) : plain(row[i]).padEnd(widths[i]));
  return out;
}

/** Rows as spreadsheets take them: tabs between cells, the names on top. Text
 *  that a spreadsheet would run as a formula gets an apostrophe in front:
 *  someone else may have put it in the database. */
export function tabbed(columns: Column[], rows: Row[], order: number[]): string {
  const cell = (v: string | null) => {
    if (v === null) return "";
    const safe = /^\s*[=@]/.test(v) || (/^\s*[+-]/.test(v) && !/^\s*[+-][\d\s.,:()e+-]*$/i.test(v)) ? `'${v}` : v;
    return /[\t\n\r"]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
  };
  return [columns.map((c) => c.name), ...order.map((r) => rows[r])].map((r) => r.map(cell).join("\t")).join("\n");
}

/** What to call a file with this result: the first table it comes from. */
export function fileName(columns: Column[], schema: Schema | null): string {
  const id = columns.find((c) => c.table !== null)?.table;
  const name = schema?.tables.find((t) => t.id === id)?.name ?? "";
  return name.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 80) || "result";
}
