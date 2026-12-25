import type { Column, Link, Row, Schema, Table } from "./sqlApi";

export interface Range {
  from: number;
  to: number;
}

/** The statements in a text, without the semicolons that end them. */
export function statements(text: string): Range[] {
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
  };
  while (i < text.length) {
    const c = text[i];
    if (/\s/.test(c)) i++;
    else if (text.startsWith("--", i)) i = skipTo("\n", i);
    else if (text.startsWith("/*", i)) {
      // PostgreSQL's comments nest.
      let depth = 1;
      for (i += 2; i < text.length && depth > 0; i++) {
        if (text.startsWith("/*", i)) depth++, i++;
        else if (text.startsWith("*/", i)) depth--, i++;
      }
    } else if (c === ";") {
      finish();
      i++;
    } else {
      if (start < 0) start = i;
      const dollar = c === "$" ? /^\$(?:[A-Za-z_\u0080-\uffff][\w\u0080-\uffff]*)?\$/.exec(text.slice(i, i + 80)) : null;
      if (dollar) i = skipTo(dollar[0], i + dollar[0].length);
      else if (c === '"') i = skipTo('"', i + 1);
      else if (c === "'") i = skipTo("'", i + 1);
      else if (/[\w\u0080-\uffff]/.test(c)) {
        const word = /^[\w$\u0080-\uffff]+/.exec(text.slice(i))![0];
        i += word.length;
        // In E'…' a backslash can hide a quote.
        if (/^e$/i.test(word) && text[i] === "'") {
          for (i++; i < text.length && text[i] !== "'"; i++) if (text[i] === "\\") i++;
          i = Math.min(i + 1, text.length);
        }
      } else i++;
      end = i;
    }
  }
  finish();
  return out;
}

/** The statement the cursor is in, or just behind. */
export const statementAt = (text: string, at: number): Range | undefined => {
  const all = statements(text);
  return all.filter((s) => s.from <= at).at(-1) ?? all[0];
};

/** PostgreSQL counts characters from 1, JavaScript counts UTF-16 units from 0. */
export const offsetOf = (sql: string, position: number) => [...sql].slice(0, position - 1).join("").length;

const RESERVED = new Set("all analyse analyze and any array as asc asymmetric authorization binary both case cast check collate collation column concurrently constraint create cross current_catalog current_date current_role current_schema current_time current_timestamp current_user default deferrable desc distinct do else end except false fetch for foreign freeze from full grant group having ilike in initially inner intersect into is isnull join lateral leading left like limit localtime localtimestamp natural not notnull null offset on only or order outer overlaps placing primary references returning right select session_user similar some symmetric system_user table tablesample then to trailing true union unique user using variadic verbose when where window with".split(" "));
export const ident = (name: string) => (/^[a-z_][a-z0-9_]*$/.test(name) && !RESERVED.has(name) ? name : `"${name.replaceAll('"', '""')}"`);
export const tableName = (t: Table) => (t.schema === "public" ? ident(t.name) : `${ident(t.schema)}.${ident(t.name)}`);
const literal = (value: string, type: string) => (/^(small|big)?int|^numeric|^real|^double/.test(type) && /^-?\d+(\.\d+)?$/.test(value) ? value : `'${value.replaceAll("'", "''")}'`);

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
export function trailSql(steps: Step[], schema: Schema): string {
  if (!steps.length) return "";
  const name = (t: number, num: number) => ident(byId(schema, t)?.columns.find((c) => c.num === num)?.name ?? "?");
  const lines = [`select t${steps.length}.*`];
  const where: string[] = [];
  steps.forEach((s, i) => {
    const t = byId(schema, s.table);
    const me = `t${i + 1}`;
    if (s.via) {
      const { link, back } = s.via;
      const [mine, theirs] = back ? [link.fromColumns, link.toColumns] : [link.toColumns, link.fromColumns];
      lines.push(`join ${t ? tableName(t) : "?"} ${me} on ${mine.map((n, k) => `${me}.${name(s.table, n)} = t${i}.${name(steps[i - 1].table, theirs[k])}`).join(" and ")}`);
    } else lines.push(`from ${t ? tableName(t) : "?"} ${me}`);
    // Following a foreign key leads to one row. The other way there can be many.
    if (!s.via || s.via.back) s.columns.forEach((n, k) => where.push(`${me}.${name(s.table, n)} = ${literal(s.values[k], t?.columns.find((c) => c.num === n)?.type ?? "text")}`));
  });
  return [...lines, `where ${where.join("\n  and ")}`].join("\n");
}

/** The column that says what a row is, to show beside its id. */
export function nameColumn(t: Table | undefined) {
  const texts = t?.columns.filter((c) => /^(text|character|citext)/.test(c.type)) ?? [];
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
const plural = (n: number) => `${n.toLocaleString("en-US")} ${n === 1 ? "row" : "rows"}`;
export function outcomeText(sql: string, o: { rows: number; elapsedMs: number; truncated: boolean }, hasColumns: boolean) {
  if (o.truncated) return `First ${plural(o.rows)} in ${took(o.elapsedMs)}`;
  if (hasColumns) return `${plural(o.rows)} in ${took(o.elapsedMs)}`;
  return /^\s*(insert|update|delete|merge|with)\b/i.test(sql) || o.rows > 0 ? `${plural(o.rows)} changed in ${took(o.elapsedMs)}` : `Done in ${took(o.elapsedMs)}`;
}
