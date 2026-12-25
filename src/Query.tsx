import { Play, RefreshCw, Square, Table2 } from "lucide-react";
import { useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Connection, Server } from "./api";
import { Editor, type EditorHandle, runKey } from "./Editor";
import { count } from "./format";
import { Grid } from "./Grid";
import { ACCENT_BUTTON, BUTTON, Confirm, FIELD, type Message, ReadOnly, ROW } from "./parts";
import { nameColumn, offsetOf, outcomeText, startAt, type Step, tableName, ways } from "./sql";
import { type Column, type Row, type Schema, sqlApi, type SqlError, type Table, type Transaction } from "./sqlApi";
import { Trail } from "./Trail";

/** What's written for each connection, until the app closes. */
const drafts = new Map<string, string>();

interface Result {
  columns: Column[];
  rows: Row[];
}

interface Props {
  connection: Connection;
  /** Where in the sidebar the tables go. */
  sidebar: HTMLElement | null;
  onTransaction: (open: boolean) => void;
  say: (m: Message) => void;
}

const asError = (e: unknown): SqlError => (typeof e === "object" && e && "message" in e ? { help: null, position: null, transaction: "none", kind: "failed", ...(e as { message: string }) } : { kind: "failed", message: String(e), help: null, position: null, transaction: "none" });

export function Query({ connection, sidebar, onTransaction, say }: Props) {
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
  const [transaction, setTransaction] = useState<Transaction>("none");
  const [asking, setAsking] = useState<{ sql: string; from: number | null } | null>(null);
  const [filter, setFilter] = useState("");
  const slowFilter = useDeferredValue(filter);
  const [trail, setTrail] = useState<{ steps: Step[]; row: number } | null>(null);
  const [names, setNames] = useState<Record<string, string | null>>({});
  const editor = useRef<EditorHandle>(null);
  /** Counts runs, so what an older one still sends is ignored. */
  const run = useRef(0);
  /** The last query a click on a table wrote. */
  const written = useRef("");

  const load = useCallback((id: number) => sqlApi.schema(id).then(setSchema, (e) => say({ kind: "error", text: "Couldn’t read the tables", reason: String(e) })), [say]);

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
    onTransaction(transaction !== "none");
    return () => onTransaction(false);
  }, [transaction, onTransaction]);

  /** `from` is where the statement starts in the editor, if it's from there. */
  const start = (what: { sql: string; from: number | null } | null, confirmed = false) => {
    if (!db || running || !what) return;
    const mine = ++run.current;
    let got: Result | null = null;
    setRunning(true);
    setStatus("Running…");
    setError(null);
    setNotices([]);
    sqlApi.run(db.id, what.sql, confirmed, (e) => {
      if (mine !== run.current) return;
      if (e.kind === "columns") {
        got = { columns: e.data, rows: [] };
        setTrail(null);
        setFilter("");
        setNames({});
        asked.current.clear();
      } else if (got) got = { ...got, rows: got.rows.concat(e.data) };
      setResult(got);
    }).then((o) => {
      if (mine !== run.current) return;
      setRunning(false);
      // Rows may still be on their way, but the columns come first.
      const hasColumns = o.truncated || got !== null || /^\s*(select|table|values|show|explain)\b/i.test(what.sql);
      if (!hasColumns) setResult(null), setTrail(null);
      setStatus(outcomeText(what.sql, o, hasColumns));
      setNotices([...o.notices, ...(o.cut ? ["Values over 64 KB were cut."] : [])]);
      setTransaction(o.transaction);
      if (/^\s*(create|alter|drop|comment|rollback)\b/i.test(what.sql)) void load(db.id);
    }, (raw) => {
      if (mine !== run.current) return;
      const e = asError(raw);
      setRunning(false);
      setStatus("");
      setTransaction(e.transaction);
      if (e.kind === "confirm") return setAsking(what);
      if (e.kind === "stopped") return setStatus("Stopped");
      setResult(null);
      setTrail(null);
      setError(e);
      if (e.position && what.from !== null) editor.current?.fail(what.from + offsetOf(what.sql, e.position), e.message);
    });
  };
  const stop = () => {
    if (db && running) sqlApi.stop(db.id).catch((e) => say({ kind: "error", text: "Couldn’t stop it", reason: String(e) }));
  };
  const openTable = (t: Table) => {
    if (!db || running || !editor.current) return;
    const sql = `select *\nfrom ${tableName(t)}\nlimit 100`;
    const put = editor.current.put(sql, written.current);
    written.current = sql;
    start(put);
  };
  const copy = useCallback((text: string, done: string) => navigator.clipboard.writeText(text).then(() => say({ kind: "done", text: done }), (e) => say({ kind: "error", text: "Couldn’t copy", reason: String(e) })), [say]);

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
    <main className="flex min-w-0 flex-1 flex-col bg-content">
      {sidebar && schema && createPortal(
        <>
          {groups.map((g, i) => (
            <div key={g} className="flex flex-col gap-0.5">
              <div className="flex items-center justify-between px-2.5 pt-3.5 pb-1">
                <h2 className="truncate font-semibold text-fg">Tables in {g}</h2>
                {i === 0 && <button aria-label="Refresh tables" className="hover:text-fg" onClick={() => db && void load(db.id)}><RefreshCw size={14} /></button>}
              </div>
              {schema.tables.filter((t) => t.schema === g).map((t) => (
                <button key={t.id} onClick={() => openTable(t)} className={`${ROW} h-7 hover:bg-toolbar-hover`}>
                  <Table2 size={14} className="shrink-0" />
                  <span className="min-w-0 flex-1 truncate">{t.name}</span>
                  <span className="text-[10px] tabular-nums">{t.kind === "view" ? "view" : t.rows === null ? "" : count(t.rows)}</span>
                </button>
              ))}
            </div>
          ))}
          {!schema.tables.length && <p className="px-2.5 pt-3.5">This database has no tables you can see.</p>}
        </>,
        sidebar,
      )}
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2.5 border-b border-line bg-toolbar p-2.5">
        {running ? <button className={BUTTON} onClick={stop}><Square size={16} /> Stop</button> : <button className={ACCENT_BUTTON} disabled={!db} onClick={() => start(editor.current?.chosen() ?? null)}><Play size={16} /> Run</button>}
        <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{running ? "Esc" : runKey}</kbd>
        <span role="status" className="text-fg tabular-nums">{failed ? "" : db ? status : "Connecting…"}</span>
        {transaction !== "none" && (
          <span className="flex items-center gap-2">
            <span className="text-warning-text">{transaction === "open" ? "Transaction open" : "Transaction failed"}</span>
            {transaction === "open" && <button className={BUTTON} disabled={running} onClick={() => start({ sql: "commit", from: null })}>Commit</button>}
            <button className={BUTTON} disabled={running} onClick={() => start({ sql: "rollback", from: null })}>Roll back</button>
          </span>
        )}
        <div className="ml-auto flex items-center gap-3">
          {result && result.rows.length > 0 && <input aria-label="Filter rows" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter these rows" spellCheck={false} className={`${FIELD} h-8 w-[220px]`} />}
          {production && db && <ReadOnly on={readOnly} onChange={lock} what="You’ll confirm each statement that writes." />}
        </div>
      </div>
      {failed ? (
        <div className="flex flex-1 items-center justify-center p-6"><p role="alert" className="max-w-lg rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{failed}</p></div>
      ) : (
        <>
          <Editor ref={editor} text={drafts.get(connection.url) ?? ""} schema={schema} onChange={(t) => drafts.set(connection.url, t)} onRun={() => start(editor.current?.chosen() ?? null)} onStop={stop} />
          {error && (
            <div role="alert" className="shrink-0 border-b border-line bg-danger-subtle px-4 py-2.5 text-fg select-text">
              <p>{error.message}</p>
              {error.help && <p className="text-fg-secondary">{error.help}</p>}
            </div>
          )}
          {notices.length > 0 && <ul className="max-h-24 shrink-0 overflow-auto border-b border-line px-4 py-2 select-text">{notices.map((n, i) => <li key={i}>{n}</li>)}</ul>}
          {result ? (
            <Grid key={run.current} columns={result.columns} rows={result.rows} filter={slowFilter} linked={linked} named={named} nameOf={(c, v) => names[`${lead[c]!.table} ${v}`] ?? undefined} from={trail?.row ?? null} onFollow={follow} onSee={see} onCopy={(v) => void copy(v, "Value copied")} />
          ) : (
            <div className="flex flex-1 items-center justify-center p-6 text-center">{running || error || status ? "" : "Pick a table, or write a query"}</div>
          )}
          {trail && db && schema ? (
            <Trail db={db.id} schema={schema} steps={trail.steps} onSteps={(steps) => setTrail(steps.length ? { ...trail, steps } : null)} onCopy={(sql) => void copy(sql, "Trail copied")} />
          ) : (
            linked.some(Boolean) && result!.rows.length > 0 && <p className="shrink-0 border-t border-line bg-toolbar px-3.5 py-2">Click an underlined value, or press Enter on it, to walk to the row it points at.</p>
          )}
        </>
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
