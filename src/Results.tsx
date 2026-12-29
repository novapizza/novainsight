// What a tab of the Query screen shows of a statement: whether it runs, what
// it returned, and the walk through the rows. The tab with the editor and the
// tabs of tables both run through here, each on its own connection.
import { Copy, Download } from "lucide-react";
import { type ReactNode, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import type { Engine, Server } from "./api";
import { ExportDialog } from "./ExportDialog";
import { count } from "./format";
import { Grid, type Sort } from "./Grid";
import { FIELD, ICON_BUTTON, type Message, Segments } from "./parts";
import { type PlanStatement, readPlan } from "./plan";
import { PlanTree } from "./PlanTree";
import { Raw } from "./Raw";
import { type Ran, runAll } from "./runAll";
import { arrange, brief, fileName, nameColumn, startAt, type Step, tabbed, ways } from "./sql";
import { type Column, type Format, type Outcome, type Row, type Schema, sqlApi, type SqlError, type Transaction } from "./sqlApi";
import { Trail } from "./Trail";

export interface Result {
  /** What returned it. */
  sql: string;
  columns: Column[];
  rows: Row[];
  /** The query had more rows than these. */
  more?: boolean;
}

/** A statement to run. `from` is where it starts in the editor, if it's from there. */
export interface What {
  sql: string;
  from: number | null;
}

/** How long it's been running. */
function Running() {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const t = setInterval(() => setSeconds((s) => s + 1), 1000);
    return () => clearInterval(t);
  }, []);
  return <>Running{seconds > 1 ? `, ${seconds} s` : "…"}</>;
}

const asError = (e: unknown): SqlError => (typeof e === "object" && e && "message" in e ? { help: null, position: null, transaction: "none", kind: "failed", ...(e as { message: string }) } : { kind: "failed", message: String(e), help: null, position: null, transaction: "none" });

interface Wants {
  /** The connection statements run on. null until it's open. */
  db: Server | null;
  engine: Engine;
  schema: Schema | null;
  say: (m: Message) => void;
  /** A statement ended well. */
  onDone?: (what: What, outcome: Outcome) => void;
  /** The server said where a statement is wrong. */
  onWrong?: (what: What, error: SqlError) => void;
  /** Everything that was asked for has run, or up to what went wrong. */
  onEnd?: () => void;
  /** What to say when a statement would write, where the connection only ever reads. */
  readsOnly?: string;
}

/** What waits for a yes, because the first of it may write to production. */
interface Asking {
  rest: What[];
  /** The statements before it. */
  before: Ran;
}

/** Runs statements on one connection and keeps what the last run returned. */
export function useResults({ db, engine, schema, say, onDone, onWrong, onEnd, readsOnly }: Wants) {
  const [running, setRunning] = useState(false);
  const [status, setStatus] = useState("");
  const [notices, setNotices] = useState<string[]>([]);
  const [error, setError] = useState<SqlError | null>(null);
  /** What each statement of the last run returned, of those that return something. */
  const [results, setResults] = useState<Result[]>([]);
  const [shown, setShown] = useState(0);
  const result: Result | null = results[shown] ?? null;
  const [asking, setAsking] = useState<Asking | null>(null);
  /** How the server would run the last statement Explain was asked for. It takes the result's place. */
  const [plan, setPlan] = useState<PlanStatement[] | null>(null);
  const [planning, setPlanning] = useState(false);
  const [transaction, setTransaction] = useState<Transaction>("none");
  const [filter, setFilter] = useState("");
  const slowFilter = useDeferredValue(filter);
  const [sort, setSort] = useState<Sort>(null);
  const [view, setView] = useState<"grid" | "raw">(() => (localStorage.getItem("results") === "raw" ? "raw" : "grid"));
  const [stopping, setStopping] = useState(false);
  const [choosing, setChoosing] = useState(false);
  /** Rows written so far, while a result goes to a file. */
  const [exported, setExported] = useState<number | null>(null);
  const [trail, setTrail] = useState<{ steps: Step[]; row: number } | null>(null);
  const [names, setNames] = useState<Record<string, string | null>>({});
  /** Counts runs, so what an older one still sends is ignored. */
  const run = useRef(0);
  /** The connection in use and whether this is still on screen: what another
   *  connection or a closed tab still sends is for nobody. */
  const now = useRef({ db, shown: true });
  useEffect(() => {
    now.current = { db, shown: true };
    return () => void (now.current.shown = false);
  });
  const stale = (mine: number) => mine !== run.current || !now.current.shown || now.current.db !== db;
  const told = useRef({ onDone, onWrong, onEnd });
  useEffect(() => void (told.current = { onDone, onWrong, onEnd }));
  /** Stop was pressed, so what's left doesn't start. */
  const halted = useRef(false);
  /** The user chose which result to look at, so the next one doesn't come in front of it. */
  const picked = useRef(false);
  /** Shows another result. What was filtered or followed belonged to the one before. */
  const look = (i: number) => {
    setShown(i);
    setTrail(null);
    setFilter("");
    setSort(null);
  };
  const pick = (i: number) => {
    picked.current = true;
    if (i !== shown) look(i);
  };

  const begin = (list: What[], confirmed: boolean, before: Ran | null) => {
    if (!db || running || !list.length) return;
    const mine = ++run.current;
    let front = (before?.results.length ?? 0) - 1;
    halted.current = false;
    picked.current = false;
    setAsking(null);
    setPlan(null);
    setPlanning(false);
    setRunning(true);
    setStopping(false);
    setStatus("");
    setError(null);
    setNotices([]);
    void runAll({
      list,
      before,
      batches: engine === "sqlserver",
      run: (sql, on) => sqlApi.run(db.id, sql, confirmed, on),
      goesOn: () => !halted.current && !stale(mine),
      onDone: (what, o) => {
        if (stale(mine)) return;
        setTransaction(o.transaction);
        told.current.onDone?.(what, o);
      },
      onResults: (all) => {
        if (stale(mine)) return;
        setResults(all);
        if (all.length - 1 <= front) return;
        // The first one takes the place of what the last run left.
        if (front < 0) setNames({}), asked.current.clear();
        front = all.length - 1;
        if (!picked.current) look(front);
      },
    }).then((ran) => {
      if (stale(mine)) return;
      const all = ran.results;
      setRunning(false);
      setResults(all);
      // Fewer than before when what a failed statement had sent is dropped, or when nothing returned any.
      if (!all.length) look(0);
      else if (all.length - 1 < front) look(all.length - 1);
      setStatus(ran.status);
      setNotices(ran.notices);
      if (ran.wrong) failed(list.slice(ran.wrong.at), ran, ran.wrong.raw);
      told.current.onEnd?.();
    });
  };
  /** `rest` begins with the statement that went wrong. */
  const failed = (rest: What[], before: Ran, raw: unknown) => {
    const given = asError(raw);
    // "Allow edits first" is no advice where edits can't be allowed.
    const e = given.kind === "readOnly" && readsOnly ? { ...given, message: readsOnly } : given;
    setTransaction(e.transaction);
    if (e.kind === "confirm") return setAsking({ rest, before });
    if (e.kind === "stopped") return e.help ? setNotices((n) => [...n, e.help!]) : undefined;
    if (e.kind === "timedOut") return setError({ ...e, help: [e.help, "If this query needs longer, raise the limit in Settings."].filter(Boolean).join(" ") });
    setError(e);
    // Of several, it should be clear which one it was.
    if (e.kind !== "tooBig") told.current.onWrong?.(rest[0], before.done || rest.length > 1 ? { ...e, position: e.position ?? 1 } : e);
  };
  const start = (what: What | What[]) => begin([what].flat(), false, null);
  /** The answer to `asking`. A yes is for all that's left. */
  const answer = (yes: boolean) => {
    setAsking(null);
    if (yes && asking) begin(asking.rest, true, asking.before);
  };
  /** Says why something can't be run, instead of running it. */
  const refuse = (message: string) => {
    if (running) return;
    setStatus("");
    setNotices([]);
    setError({ kind: "failed", message, help: null, position: null, transaction });
  };
  /** Asks how the server would run it. That doesn't run it, so nothing is confirmed or changed. */
  const explain = (what: What | null) => {
    if (!db || running || planning || !what) return;
    const mine = ++run.current;
    const fail = (e: SqlError) => {
      setError(e);
      told.current.onWrong?.(what, e);
    };
    setPlanning(true);
    setStatus("");
    setError(null);
    setNotices([]);
    sqlApi.plan(db.id, what.sql).then((answer) => {
      if (stale(mine)) return;
      setPlanning(false);
      try {
        setPlan(readPlan(engine, answer));
      } catch (e) {
        return fail({ kind: "failed", message: e instanceof Error ? e.message : String(e), help: null, position: null, transaction });
      }
      setResults([]);
      look(0);
      setStatus("Planned, not run");
    }, (raw) => {
      if (stale(mine)) return;
      setPlanning(false);
      fail(asError(raw));
    });
  };
  const exportTo = (format: Format) => {
    setChoosing(false);
    if (!db || running || !result) return;
    const mine = run.current;
    setRunning(true);
    setStopping(false);
    setExported(0);
    const over = (t: Transaction) => {
      if (stale(mine)) return;
      setRunning(false);
      setExported(null);
      setTransaction(t);
    };
    sqlApi.export(db.id, result.sql, format, fileName(result.columns, schema), (n) => !stale(mine) && setExported(n)).then((done) => {
      over(done?.transaction ?? transaction);
      if (done) say({ kind: "done", text: `${done.rows.toLocaleString("en-US")} ${done.rows === 1 ? "row" : "rows"} exported`, reason: done.path, stays: true });
    }, (raw) => {
      const e = asError(raw);
      over(raw && typeof raw === "object" && "transaction" in raw ? e.transaction : transaction);
      const longer = e.kind === "timedOut" ? "If it needs longer, raise the limit in Settings." : null;
      if (e.kind === "stopped") say({ kind: "done", text: "Export stopped, no file was made" });
      else say({ kind: "error", text: "Couldn’t export this", reason: [e.message, e.help, longer].filter(Boolean).join(" "), stays: true });
    });
  };
  const stop = () => {
    if (!db || !running) return;
    setStopping(true);
    halted.current = true;
    sqlApi.stop(db.id).catch((e) => say({ kind: "error", text: "Couldn’t stop it", reason: String(e) }));
  };
  const copy = useCallback((text: string, done: string) => navigator.clipboard.writeText(text).then(() => say({ kind: "done", text: done }), (e) => say({ kind: "error", text: "Couldn’t copy", reason: String(e) })), [say]);

  const order = useMemo(() => (result ? arrange(result.rows, result.columns, slowFilter, sort) : []), [result, slowFilter, sort]);
  const lead = useMemo(() => (result && schema ? ways(result.columns, schema) : []), [result?.columns, schema]);
  const linked = useMemo(() => lead.map(Boolean), [lead]);
  /** For columns that point at other rows: the column with their names. */
  const show = useMemo(() => lead.map((w) => (w?.link && w.cells.length === 1 ? nameColumn(schema?.tables.find((t) => t.id === w.table)) : undefined)), [lead, schema]);
  const named = useMemo(() => show.map(Boolean), [show]);
  const asked = useRef(new Set<string>());
  const timer = useRef(0);
  const see = useCallback((visible: number[]) => {
    clearTimeout(timer.current);
    if (!db || !result || !show.some(Boolean)) return;
    // Names wait until scrolling pauses.
    timer.current = window.setTimeout(() => show.forEach((s, c) => {
      const way = lead[c];
      if (!s || !way) return;
      const values = [...new Set(visible.flatMap((r) => result.rows[r]?.[c] ?? []))].filter((v) => !asked.current.has(`${way.table} ${v}`));
      if (!values.length) return;
      for (const v of values) asked.current.add(`${way.table} ${v}`);
      // They're an extra. Without them the ids still work.
      sqlApi.names(db.id, way.table, way.columns[0], s.num, values).then((found) => setNames((all) => ({ ...all, ...Object.fromEntries(found.map(([k, n]) => [`${way.table} ${k}`, n])) })), () => {});
    }), 60);
  }, [db, result, show, lead]);
  const follow = (row: number, column: number) => {
    const way = lead[column];
    const steps = way && result && schema && startAt(way, column, result.columns, result.rows[row], schema);
    if (steps) setTrail({ steps, row });
  };
  const nameOf = (c: number, v: string) => names[`${lead[c]!.table} ${v}`] ?? undefined;
  const pickView = (v: "grid" | "raw") => (setView(v), localStorage.setItem("results", v));

  return { db, engine, schema, running, status, notices, error, results, shown, pick, result, asking, answer, refuse, plan, planning, transaction, filter, setFilter, sort, setSort, view, pickView, stopping, choosing, setChoosing, exported, trail, setTrail, runs: run.current, order, linked, named, nameOf, see, follow, start, explain, stop, exportTo, copy };
}

export type Results = ReturnType<typeof useResults>;

/** In a toolbar: what the connection is doing, or what the last statement did. `failed` is why there's no connection. */
export function Status({ r, failed }: { r: Results; failed: string }) {
  return <span role="status" className="text-fg tabular-nums">{failed ? "" : !r.db ? "Connecting…" : r.planning ? "Planning…" : r.stopping && r.running ? "Stopping…" : r.exported !== null ? (r.exported ? `Exporting, ${count(r.exported)} rows` : "Exporting…") : r.running ? <Running /> : r.status}</span>;
}

/** In a toolbar: what can be done with the rows that are shown. */
export function ResultTools({ r }: { r: Results }) {
  const { result, order } = r;
  return (
    <>
      {result && result.rows.length > 0 && <input aria-label="Filter rows" value={r.filter} onChange={(e) => r.setFilter(e.target.value)} placeholder="Filter these rows" spellCheck={false} className={`${FIELD} h-8 w-[220px]`} />}
      {result && result.columns.length > 0 && <Segments label="Show results as" hideLabel value={r.view} onPick={r.pickView} options={[["grid", "Grid"], ["raw", "Raw"]]} />}
      {result && order.length > 0 && <button className={ICON_BUTTON} aria-label="Copy rows" disabled={r.running} onClick={() => void r.copy(tabbed(result.columns, result.rows, order), `${order.length.toLocaleString("en-US")} ${order.length === 1 ? "row" : "rows"} copied`)}><Copy size={16} /></button>}
      {result && result.columns.length > 0 && <button className={ICON_BUTTON} aria-label="Export to a file" disabled={r.running} onClick={() => r.setChoosing(true)}><Download size={16} /></button>}
    </>
  );
}

/** One tab for each result, when there are several. */
function ResultTabs({ r }: { r: Results }) {
  return (
    <div role="tablist" aria-label="Results" className="flex shrink-0 overflow-x-auto border-b border-line bg-toolbar px-1">
      {r.results.map((x, i) => (
        <button key={i} role="tab" aria-selected={i === r.shown} title={x.sql.slice(0, 1000)} onClick={() => r.pick(i)} className={`flex h-8 max-w-[260px] shrink-0 items-center gap-1.5 border-b-2 px-2.5 text-[11px] ${i === r.shown ? "border-accent text-fg" : "border-transparent hover:text-fg"}`}>
          <span className="tabular-nums">{i + 1}</span>
          <span className="truncate">{brief(x.sql)}</span>
          <span className="shrink-0 text-fg-tertiary tabular-nums">{x.more ? "first " : ""}{count(x.rows.length)}</span>
        </button>
      ))}
    </div>
  );
}

/** Under the toolbar: what went wrong, what the server noted, and the rows or the plan. */
export function ResultArea({ r, failed, idle, children }: { r: Results; /** Why there's no connection. */ failed: string; /** What to say before anything ran. */ idle: string; /** Goes under `failed`. */ children?: ReactNode }) {
  const { db, schema, error, notices, running, planning, result, plan, view, order, trail, linked } = r;
  return (
    <>
      {error && (
        <div role="alert" className="shrink-0 border-b border-line bg-danger-subtle px-4 py-2.5 text-fg select-text">
          <p>{error.message}</p>
          {error.help && <p className="text-fg-secondary">{error.help}</p>}
        </div>
      )}
      {notices.length > 0 && <ul className="max-h-24 shrink-0 overflow-auto border-b border-line px-4 py-2 select-text">{notices.map((n, i) => <li key={i}>{n}</li>)}</ul>}
      {!failed && !plan && r.results.length > 1 && <ResultTabs r={r} />}
      {failed ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6">
          <p role="alert" className="max-w-lg rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{failed}</p>
          {children}
        </div>
      ) : running && !result?.rows.length && r.results.length < 2 ? (
        <div className="flex-1" />
      ) : plan ? (
        <PlanTree plan={plan} onCopy={(text, done) => void r.copy(text, done)} />
      ) : result && view === "raw" ? (
        <Raw key={`${r.runs} ${r.shown}`} columns={result.columns} rows={result.rows} order={order} />
      ) : result ? (
        <Grid key={`${r.runs} ${r.shown}`} columns={result.columns} rows={result.rows} order={order} sort={r.sort} onSort={r.setSort} linked={linked} named={r.named} nameOf={r.nameOf} from={trail?.row ?? null} onFollow={r.follow} onSee={r.see} onCopy={(v) => void r.copy(v, "Value copied")} />
      ) : (
        <div className="flex flex-1 items-center justify-center p-6 text-center">{running || planning || error || r.status ? "" : idle}</div>
      )}
      {trail && db && schema ? (
        <Trail db={db.id} engine={r.engine} schema={schema} steps={trail.steps} onSteps={(steps) => r.setTrail(steps.length ? { ...trail, steps } : null)} onCopy={(sql) => void r.copy(sql, "Trail copied")} />
      ) : (
        view === "grid" && linked.some(Boolean) && result!.rows.length > 0 && <p className="shrink-0 border-t border-line bg-toolbar px-3.5 py-2">Click an underlined value, or press Enter on it, to walk to the row it points at.</p>
      )}
      {r.choosing && <ExportDialog onExport={r.exportTo} onCancel={() => r.setChoosing(false)} />}
    </>
  );
}
