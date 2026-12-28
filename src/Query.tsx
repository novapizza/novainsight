import { Bookmark, Copy, Download, Pencil, Play, RefreshCw, Square, Table2, Waypoints } from "lucide-react";
import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Connection, Server } from "./api";
import { Editor, type EditorHandle, runKey } from "./Editor";
import { ExportDialog } from "./ExportDialog";
import { count } from "./format";
import { Grid, type Sort } from "./Grid";
import { known, remember } from "./search";
import { ACCENT_BUTTON, BUTTON, Confirm, FIELD, ICON_BUTTON, type Message, ReadOnly, ROW, Segments } from "./parts";
import { type PlanStatement, readPlan } from "./plan";
import { PlanTree } from "./PlanTree";
import { drafts, queriesApi, type SavedQuery } from "./queries";
import { Raw } from "./Raw";
import { SaveQuery } from "./SaveQuery";
import { arrange, firstRows, nameColumn, fileName, offsetOf, outcomeText, startAt, type Step, tabbed, ways } from "./sql";
import { type Column, type Format, type Row, type Schema, sqlApi, type SqlError, type Table, type Transaction } from "./sqlApi";
import { Trail } from "./Trail";

const saveKey = runKey.startsWith("⌘") ? "⌘ S" : "Ctrl S";

/** The sidebar lists this many tables per schema. Search finds the others. */
const LISTED = 500;

interface Result {
  /** What returned it. */
  sql: string;
  columns: Column[];
  rows: Row[];
}

/** Something to open here. A new `n` makes it a new wish. */
export interface Wish {
  n: number;
  url: string;
  table?: number;
  sql?: string;
  saved?: SavedQuery;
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

interface Props {
  connection: Connection;
  /** Kept in the background while Doctor is in front: what runs goes on, and what's written stays. */
  hidden?: boolean;
  wish: Wish | null;
  /** Where in the sidebar the tables go. */
  sidebar: HTMLElement | null;
  onTransaction: (open: boolean) => void;
  /** The saved queries of all connections. */
  queries: SavedQuery[];
  onQueries: () => void;
  inMemory: boolean;
  say: (m: Message) => void;
}

const asError = (e: unknown): SqlError => (typeof e === "object" && e && "message" in e ? { help: null, position: null, transaction: "none", kind: "failed", ...(e as { message: string }) } : { kind: "failed", message: String(e), help: null, position: null, transaction: "none" });

export function Query({ connection, hidden = false, wish, sidebar, onTransaction, queries, onQueries, inMemory, say }: Props) {
  const production = connection.env === "Production";
  const [db, setDb] = useState<Server | null>(null);
  const [schema, setSchema] = useState<Schema | null>(null);
  const [failed, setFailed] = useState("");
  const [readOnly, setReadOnly] = useState(production);
  const [running, setRunning] = useState(false);
  const [status, setStatus] = useState("");
  const [notices, setNotices] = useState<string[]>([]);
  const [error, setError] = useState<SqlError | null>(null);
  const [result, setResult] = useState<Result | null>(null);
  /** How the server would run the last statement Explain was asked for. It takes the result's place. */
  const [plan, setPlan] = useState<PlanStatement[] | null>(null);
  const [planning, setPlanning] = useState(false);
  const [transaction, setTransaction] = useState<Transaction>("none");
  const [asking, setAsking] = useState<{ sql: string; from: number | null } | null>(null);
  const [filter, setFilter] = useState("");
  const slowFilter = useDeferredValue(filter);
  const [sort, setSort] = useState<Sort>(null);
  const [view, setView] = useState<"grid" | "raw">(() => (localStorage.getItem("results") === "raw" ? "raw" : "grid"));
  const [stopping, setStopping] = useState(false);
  const [choosing, setChoosing] = useState(false);
  /** Rows written so far, while a result goes to a file. */
  const [exported, setExported] = useState<number | null>(null);
  const [trail, setTrail] = useState<{ steps: Step[]; row: number } | null>(null);
  /** What was in the editor last time. null until it's read. */
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState<{ sql: string; from: number; query?: SavedQuery; editing?: boolean } | null>(null);
  const [names, setNames] = useState<Record<string, string | null>>({});
  const editor = useRef<EditorHandle>(null);
  /** Counts runs, so what an older one still sends is ignored. */
  const run = useRef(0);
  /** The last query a click on a table wrote. */
  const written = useRef("");

  const load = useCallback((id: number) => sqlApi.schema(id).then((s) => (known.set(connection.url, s), setSchema(s)), (e) => say({ kind: "error", text: "Couldn’t read the tables", reason: String(e) })), [say, connection.url]);

  useEffect(() => {
    let live = true;
    const opened = sqlApi.open(connection.url, production);
    opened.then((s) => {
      if (!live) return;
      setDb(s);
      void load(s.id);
    }, (e) => live && setFailed(String(e)));
    return () => {
      live = false;
      run.current++;
      opened.then((s) => sqlApi.close(s.id), () => {});
    };
  }, [connection, production, load]);

  useEffect(() => {
    let live = true;
    drafts.get(connection.url).then((t) => live && setDraft(t), (e) => {
      if (!live) return;
      setDraft("");
      say({ kind: "error", text: "Couldn’t read what you wrote last time", reason: String(e) });
    });
    return () => {
      live = false;
      drafts.flush();
    };
  }, [connection.url, say]);

  const mine = useMemo(() => queries.filter((q) => q.connection === connection.url), [queries, connection.url]);
  const save = () => {
    const now = editor.current?.chosen();
    if (!now) return say({ kind: "error", text: "Nothing to save yet", reason: "Write a query first." });
    setSaving({ sql: now.sql, from: now.from, query: mine.find((q) => q.id === now.saved) ?? mine.find((q) => q.sql === now.sql) });
  };
  const openSaved = (q: SavedQuery) => {
    editor.current?.put(q.sql, written.current, q.id);
    written.current = q.sql;
    editor.current?.focus();
  };
  const remove = (q: SavedQuery) => {
    const failed = (e: unknown) => say({ kind: "error", text: "Couldn’t change your saved queries", reason: String(e) });
    setSaving(null);
    queriesApi.remove(q.id).then(() => {
      onQueries();
      say({ kind: "done", text: `${q.name} deleted`, undo: () => void queriesApi.save({ ...q, id: null }).then(onQueries, failed) });
    }, failed);
  };
  const latestSave = useRef(save);
  useEffect(() => void (latestSave.current = save));
  const inFront = useRef(!hidden);
  useEffect(() => void (inFront.current = !hidden));
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "s") return;
      // The web view would save the page.
      e.preventDefault();
      if (inFront.current && !document.querySelector("dialog[open]")) latestSave.current();
    };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, []);

  useEffect(() => {
    onTransaction(transaction !== "none");
    return () => onTransaction(false);
  }, [transaction, onTransaction]);

  /** `from` is where the statement starts in the editor, if it's from there. */
  const start = (what: { sql: string; from: number | null } | null, confirmed = false) => {
    if (!db || running || !what) return;
    const mine = ++run.current;
    let got: Result | null = null;
    setPlan(null);
    setPlanning(false);
    setRunning(true);
    setStopping(false);
    setStatus("");
    setError(null);
    setNotices([]);
    sqlApi.run(db.id, what.sql, confirmed, (e) => {
      if (mine !== run.current) return;
      if (e.kind === "columns") {
        got = { sql: what.sql, columns: e.data, rows: [] };
        setTrail(null);
        setFilter("");
        setSort(null);
        setNames({});
        asked.current.clear();
      } else if (got) got = { ...got, rows: got.rows.concat(e.data) };
      setResult(got);
    }).then((o) => {
      if (mine !== run.current) return;
      setRunning(false);
      // Asked of the outcome, because the columns may still be on their way.
      if (!o.hasColumns) setResult(null), setTrail(null);
      setStatus(outcomeText(what.sql, o, o.hasColumns));
      setNotices([...o.notices, ...(o.cut ? ["Values over 64 KB were cut."] : [])]);
      setTransaction(o.transaction);
      if (what.from !== null) remember(connection.url, what.sql, o.elapsedMs, o.rows);
      if (/\b(create|alter|drop|comment|rollback|sp_rename)\b/i.test(what.sql)) void load(db.id);
    }, (raw) => {
      if (mine !== run.current) return;
      const e = asError(raw);
      setRunning(false);
      setStatus("");
      setTransaction(e.transaction);
      if (e.kind === "confirm") return setAsking(what);
      // What came in so far stays. Without any, "No rows" would be a guess.
      if ((e.kind === "stopped" || e.kind === "timedOut" || e.kind === "tooBig") && !got?.rows.length) setResult(null);
      if (e.kind === "stopped") return setStatus("Stopped"), setNotices(e.help ? [e.help] : []);
      if (e.kind === "timedOut" || e.kind === "tooBig") return setStatus("Stopped"), setError(e.kind === "timedOut" ? { ...e, help: [e.help, "If this query needs longer, raise the limit in Settings."].filter(Boolean).join(" ") } : e);
      setResult(null);
      setTrail(null);
      setError(e);
      if (e.position && what.from !== null) editor.current?.fail(what.from + offsetOf(what.sql, e.position), e.message);
    });
  };
  /** Asks how the server would run it. That doesn't run it, so nothing is confirmed or changed. */
  const explain = (what: { sql: string; from: number | null } | null) => {
    if (!db || running || planning || !what) return;
    const mine = ++run.current;
    const fail = (e: SqlError) => {
      setError(e);
      if (e.position && what.from !== null) editor.current?.fail(what.from + offsetOf(what.sql, e.position), e.message);
    };
    setPlanning(true);
    setStatus("");
    setError(null);
    setNotices([]);
    sqlApi.plan(db.id, what.sql).then((answer) => {
      if (mine !== run.current) return;
      setPlanning(false);
      try {
        setPlan(readPlan(connection.engine, answer));
      } catch (e) {
        return fail({ kind: "failed", message: e instanceof Error ? e.message : String(e), help: null, position: null, transaction });
      }
      setResult(null);
      setTrail(null);
      setStatus("Planned, not run");
    }, (raw) => {
      if (mine !== run.current) return;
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
      if (mine !== run.current) return;
      setRunning(false);
      setExported(null);
      setTransaction(t);
    };
    sqlApi.export(db.id, result.sql, format, fileName(result.columns, schema), (n) => mine === run.current && setExported(n)).then((done) => {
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
    sqlApi.stop(db.id).catch((e) => say({ kind: "error", text: "Couldn’t stop it", reason: String(e) }));
  };
  const openTable = (t: Table) => {
    if (!db || running || !editor.current) return;
    const sql = firstRows(t, connection.engine);
    const put = editor.current.put(sql, written.current);
    written.current = sql;
    start(put);
  };
  const granted = useRef(0);
  useEffect(() => {
    // SQL can be put in the editor without a connection, a table can't.
    if (!wish || draft === null || granted.current === wish.n || (wish.table !== undefined && (!db || !schema || running))) return;
    granted.current = wish.n;
    if (wish.saved) return openSaved(wish.saved);
    if (wish.sql !== undefined) return void editor.current?.put(wish.sql, written.current);
    const t = schema?.tables.find((x) => x.id === wish.table);
    if (t) openTable(t);
    else say({ kind: "error", text: "This table is gone", reason: "Refresh the tables to see what’s there now." });
  }, [wish, db, schema, running, draft]);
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
  const lock = (on: boolean) => {
    if (db) sqlApi.setReadOnly(db.id, on).then(() => setReadOnly(on), (e) => say({ kind: "error", text: "Couldn’t change that", reason: String(e) }));
  };

  const groups = [...new Set(schema?.tables.map((t) => t.schema))];
  return (
    <main hidden={hidden} className={hidden ? "" : "flex min-w-0 flex-1 flex-col bg-content"}>
      {sidebar && createPortal(
        <>
          {mine.length > 0 && (
            <div className="flex flex-col gap-0.5">
              <h2 className="px-2.5 pt-3.5 pb-1 font-semibold text-fg">Saved queries</h2>
              {mine.map((q) => (
                <div key={q.id} className="group relative">
                  <button onClick={() => openSaved(q)} className={`${ROW} h-7 pr-8! hover:bg-toolbar-hover`}>
                    <Bookmark size={14} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{q.name}</span>
                  </button>
                  <button aria-label={`Edit ${q.name}`} onClick={() => setSaving({ sql: q.sql, from: 0, query: q, editing: true })} className="absolute top-0.5 right-1.5 flex size-6 items-center justify-center rounded-md opacity-0 group-hover:opacity-100 hover:text-fg focus-visible:opacity-100"><Pencil size={14} /></button>
                </div>
              ))}
            </div>
          )}
          {schema && (
            <>
              {groups.map((g, i) => (
                <div key={g} className="flex flex-col gap-0.5">
                  <div className="flex items-center justify-between px-2.5 pt-3.5 pb-1">
                    <h2 className="truncate font-semibold text-fg">Tables in {g}</h2>
                    {i === 0 && <button aria-label="Refresh tables" className="hover:text-fg" onClick={() => db && void load(db.id)}><RefreshCw size={14} /></button>}
                  </div>
                  {schema.tables.filter((t) => t.schema === g).slice(0, LISTED).map((t) => (
                    <button key={t.id} onClick={() => openTable(t)} className={`${ROW} h-7 hover:bg-toolbar-hover`}>
                      <Table2 size={14} className="shrink-0" />
                      <span className="min-w-0 flex-1 truncate">{t.name}</span>
                      <span className="text-[10px] tabular-nums">{t.kind === "view" ? "view" : t.rows === null ? "" : count(t.rows)}</span>
                    </button>
                  ))}
                  {schema.tables.filter((t) => t.schema === g).length > LISTED && <p className="px-2.5 py-1 text-[11px]">And {count(schema.tables.filter((t) => t.schema === g).length - LISTED)} more. Jump to one by name.</p>}
                </div>
              ))}
              {schema.more && <p className="px-2.5 pt-3.5 text-[11px] text-warning-text">This database is very big. Some tables or columns aren’t listed.</p>}
              {!schema.tables.length && <p className="px-2.5 pt-3.5">This database has no tables you can see.</p>}
            </>
          )}
        </>,
        sidebar,
      )}
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2.5 border-b border-line bg-toolbar p-2.5">
        {running ? <button className={BUTTON} disabled={stopping} onClick={stop}><Square size={16} /> Stop</button> : <button className={ACCENT_BUTTON} disabled={!db} onClick={() => start(editor.current?.chosen() ?? null)}><Play size={16} /> Run</button>}
        <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{running ? "Esc" : runKey}</kbd>
        <button className={BUTTON} disabled={!db || running || planning} title="See how the server would run it, without running it" onClick={() => explain(editor.current?.chosen() ?? null)}><Waypoints size={16} /> Explain</button>
        <span role="status" className="text-fg tabular-nums">{failed ? "" : !db ? "Connecting…" : planning ? "Planning…" : stopping && running ? "Stopping…" : exported !== null ? (exported ? `Exporting, ${count(exported)} rows` : "Exporting…") : running ? <Running /> : status}</span>
        {transaction !== "none" && (
          <span className="flex items-center gap-2">
            <span className="text-warning-text">{transaction === "open" ? "Transaction open" : "Transaction failed"}</span>
            {transaction === "open" && <button className={BUTTON} disabled={running} onClick={() => start({ sql: "commit", from: null })}>Commit</button>}
            <button className={BUTTON} disabled={running} onClick={() => start({ sql: "rollback", from: null })}>Roll back</button>
          </span>
        )}
        <div className="ml-auto flex items-center gap-3">
          {result && result.rows.length > 0 && <input aria-label="Filter rows" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter these rows" spellCheck={false} className={`${FIELD} h-8 w-[220px]`} />}
          {result && result.columns.length > 0 && <Segments label="Show results as" hideLabel value={view} onPick={(v) => (setView(v), localStorage.setItem("results", v))} options={[["grid", "Grid"], ["raw", "Raw"]]} />}
          {result && order.length > 0 && <button className={ICON_BUTTON} aria-label="Copy rows" disabled={running} onClick={() => void copy(tabbed(result.columns, result.rows, order), `${order.length.toLocaleString("en-US")} ${order.length === 1 ? "row" : "rows"} copied`)}><Copy size={16} /></button>}
          {result && result.columns.length > 0 && <button className={ICON_BUTTON} aria-label="Export to a file" disabled={running} onClick={() => setChoosing(true)}><Download size={16} /></button>}
          <button className={BUTTON} onClick={save}><Bookmark size={16} /> Save query <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{saveKey}</kbd></button>
          {production && db && <ReadOnly on={readOnly} onChange={lock} what="You’ll confirm each statement that writes." />}
        </div>
      </div>
      {draft === null ? <div className="h-[105px] shrink-0 border-b border-line" /> : <Editor ref={editor} engine={connection.engine} text={draft} schema={schema} onChange={(t) => drafts.set(connection.url, t)} onRun={() => start(editor.current?.chosen() ?? null)} onStop={stop} />}
      {error && (
        <div role="alert" className="shrink-0 border-b border-line bg-danger-subtle px-4 py-2.5 text-fg select-text">
          <p>{error.message}</p>
          {error.help && <p className="text-fg-secondary">{error.help}</p>}
        </div>
      )}
      {notices.length > 0 && <ul className="max-h-24 shrink-0 overflow-auto border-b border-line px-4 py-2 select-text">{notices.map((n, i) => <li key={i}>{n}</li>)}</ul>}
      {failed ? (
        <div className="flex flex-1 items-center justify-center p-6"><p role="alert" className="max-w-lg rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{failed}</p></div>
      ) : running && !result?.rows.length ? (
        <div className="flex-1" />
      ) : plan ? (
        <PlanTree plan={plan} onCopy={(text, done) => void copy(text, done)} />
      ) : result && view === "raw" ? (
        <Raw key={run.current} columns={result.columns} rows={result.rows} order={order} />
      ) : result ? (
        <Grid key={run.current} columns={result.columns} rows={result.rows} order={order} sort={sort} onSort={setSort} linked={linked} named={named} nameOf={(c, v) => names[`${lead[c]!.table} ${v}`] ?? undefined} from={trail?.row ?? null} onFollow={follow} onSee={see} onCopy={(v) => void copy(v, "Value copied")} />
      ) : (
        <div className="flex flex-1 items-center justify-center p-6 text-center">{running || planning || error || status ? "" : "Pick a table, or write a query"}</div>
      )}
      {trail && db && schema ? (
        <Trail db={db.id} engine={connection.engine} schema={schema} steps={trail.steps} onSteps={(steps) => setTrail(steps.length ? { ...trail, steps } : null)} onCopy={(sql) => void copy(sql, "Trail copied")} />
      ) : (
        view === "grid" && linked.some(Boolean) && result!.rows.length > 0 && <p className="shrink-0 border-t border-line bg-toolbar px-3.5 py-2">Click an underlined value, or press Enter on it, to walk to the row it points at.</p>
      )}
      {choosing && <ExportDialog onExport={exportTo} onCancel={() => setChoosing(false)} />}
      {saving && (
        <SaveQuery
          connection={connection.url}
          sql={saving.sql}
          from={saving.query}
          editing={saving.editing}
          queries={queries}
          inMemory={inMemory}
          onDelete={remove}
          onCancel={() => setSaving(null)}
          onSaved={(q, replaced) => {
            if (!saving.editing) editor.current?.mark(saving.from, q.id);
            setSaving(null);
            onQueries();
            say({ kind: "done", text: saving.editing ? "Name saved" : replaced ? `${q.name} replaced` : `Saved as ${q.name}` });
          }}
        />
      )}
      {asking && (
        <Confirm title="Run this on production?" action="Run on production" onCancel={() => setAsking(null)} onConfirm={() => (setAsking(null), start(asking, true))}>
          <p className="font-normal">It writes to <span className="font-medium text-fg">{connection.name}</span>, or can’t be checked first.</p>
          <pre className="max-h-60 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg select-text">{asking.sql}</pre>
        </Confirm>
      )}
    </main>
  );
}
