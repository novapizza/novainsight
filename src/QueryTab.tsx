import { Bookmark, Play, Square, Waypoints } from "lucide-react";
import { type ReactNode, type Ref, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import type { Connection, Server } from "./api";
import { Editor, type EditorHandle, runKey } from "./Editor";
import { ACCENT_BUTTON, BUTTON, Confirm, type Message, ReadOnly } from "./parts";
import { drafts, queriesApi, type SavedQuery } from "./queries";
import { ResultArea, ResultTools, Status, useResults, type What } from "./Results";
import { SaveQuery } from "./SaveQuery";
import { remember } from "./search";
import { offsetOf } from "./sql";
import { type Schema, sqlApi } from "./sqlApi";

const saveKey = runKey.startsWith("⌘") ? "⌘ S" : "Ctrl S";

/** What the rest of the screen asks of the tab with the editor. */
export interface QueryTabHandle {
  /** Puts a saved query in the editor. */
  open(q: SavedQuery): void;
  /** Asks for a saved query's new name. */
  rename(q: SavedQuery): void;
  /** Puts a statement in the editor, after what's there. */
  put(sql: string): void;
}

interface Props {
  ref: Ref<QueryTabHandle>;
  connection: Connection;
  /** Another database on the connection's server than its address names. What's written is kept for each. */
  database: string | null;
  /** The connection statements run on. null until it's open. */
  db: Server | null;
  /** Why it couldn't be opened. */
  failed: string;
  /** A way out, shown under `failed`. */
  back?: ReactNode;
  schema: Schema | null;
  /** Behind another tab or another screen: what runs goes on, and what's written stays. */
  hidden: boolean;
  /** SQL or a saved query to put in the editor. A new `n` makes it a new wish. */
  wish: { n: number; sql?: string; saved?: SavedQuery } | null;
  onTransaction: (open: boolean) => void;
  /** A statement may have changed which tables there are. */
  onChanged: () => void;
  /** The saved queries of all connections. */
  queries: SavedQuery[];
  onQueries: () => void;
  inMemory: boolean;
  say: (m: Message) => void;
}

/** The editor and what its statements return. They run on the connection that can write and hold a transaction. */
export function QueryTab({ ref, connection, database, db, failed, back, schema, hidden, wish, onTransaction, onChanged, queries, onQueries, inMemory, say }: Props) {
  const production = connection.env === "Production";
  const [readOnly, setReadOnly] = useState(production);
  /** What was in the editor last time. null until it's read. */
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState<{ sql: string; from: number; query?: SavedQuery; editing?: boolean } | null>(null);
  const editor = useRef<EditorHandle>(null);
  /** The last statement that was put in the editor for the user. */
  const written = useRef("");
  const wrong = (what: What, e: { position: number | null; message: string }) => {
    if (e.position && what.from !== null) editor.current?.fail(what.from + offsetOf(what.sql, e.position), e.message);
  };
  /** A statement of this run may have changed which tables there are. */
  const changed = useRef(false);
  const r = useResults({
    db,
    engine: connection.engine,
    schema,
    say,
    onWrong: wrong,
    onDone(what, o) {
      if (what.from !== null) remember(connection.url, what.sql, o.elapsedMs, o.rows);
      if (/\b(create|alter|drop|comment|rollback|sp_rename)\b/i.test(what.sql)) changed.current = true;
    },
    onEnd() {
      if (changed.current) onChanged();
      changed.current = false;
    },
  });
  const { running, planning, transaction, asking, start, stop } = r;
  const runChosen = () => {
    if (!db || running || !editor.current) return;
    const { list, refused } = editor.current.script();
    if (refused) r.refuse(refused);
    else start(list);
  };

  useEffect(() => {
    let live = true;
    drafts.get(connection.url, database).then((t) => live && setDraft(t), (e) => {
      if (!live) return;
      setDraft("");
      say({ kind: "error", text: "Couldn’t read what you wrote last time", reason: String(e) });
    });
    return () => {
      live = false;
      drafts.flush();
    };
  }, [connection.url, database, say]);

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
  useImperativeHandle(ref, () => ({
    open: openSaved,
    rename: (q) => setSaving({ sql: q.sql, from: 0, query: q, editing: true }),
    put(sql) {
      editor.current?.put(sql, written.current);
      written.current = sql;
      editor.current?.focus();
    },
  }));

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

  const granted = useRef(0);
  useEffect(() => {
    // SQL can be put in the editor without a connection.
    if (!wish || draft === null || granted.current === wish.n) return;
    granted.current = wish.n;
    if (wish.saved) openSaved(wish.saved);
    else if (wish.sql !== undefined) editor.current?.put(wish.sql, written.current);
  }, [wish, draft]);

  const lock = (on: boolean) => {
    if (db) sqlApi.setReadOnly(db.id, on).then(() => setReadOnly(on), (e) => say({ kind: "error", text: "Couldn’t change that", reason: String(e) }));
  };

  return (
    <div role="tabpanel" aria-label="Query" hidden={hidden} className={hidden ? "" : "flex min-h-0 flex-1 flex-col"}>
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2.5 border-b border-line bg-toolbar p-2.5">
        {running ? <button className={BUTTON} disabled={r.stopping} onClick={stop}><Square size={16} /> Stop</button> : <button className={ACCENT_BUTTON} disabled={!db} onClick={runChosen}><Play size={16} /> Run</button>}
        <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{running ? "Esc" : runKey}</kbd>
        <button className={BUTTON} disabled={!db || running || planning} title="See how the server would run it, without running it" onClick={() => r.explain(editor.current?.chosen() ?? null)}><Waypoints size={16} /> Explain</button>
        <Status r={r} failed={failed} />
        {transaction !== "none" && (
          <span className="flex items-center gap-2">
            <span className="text-warning-text">{transaction === "open" ? "Transaction open" : "Transaction failed"}</span>
            {transaction === "open" && <button className={BUTTON} disabled={running} onClick={() => start({ sql: "commit", from: null })}>Commit</button>}
            <button className={BUTTON} disabled={running} onClick={() => start({ sql: "rollback", from: null })}>Roll back</button>
          </span>
        )}
        <div className="ml-auto flex items-center gap-3">
          <ResultTools r={r} />
          <button className={BUTTON} onClick={save}><Bookmark size={16} /> Save query <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{saveKey}</kbd></button>
          {production && db && <ReadOnly on={readOnly} onChange={lock} what="You’ll confirm each statement that writes." />}
        </div>
      </div>
      {draft === null ? <div className="h-[105px] shrink-0 border-b border-line" /> : <Editor ref={editor} engine={connection.engine} text={draft} schema={schema} onChange={(t) => drafts.set(connection.url, database, t)} onRun={runChosen} onStop={stop} />}
      <ResultArea r={r} failed={failed} idle="Pick a table, or write a query">{back}</ResultArea>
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
        <Confirm title="Run this on production?" action="Run on production" onCancel={() => r.answer(false)} onConfirm={() => r.answer(true)}>
          <p className="font-normal">{asking.rest.length > 1 ? "The first of these" : "It"} writes to <span className="font-medium text-fg">{connection.name}</span>, or can’t be checked first.{asking.rest.length > 1 && ` All ${asking.rest.length} run, without asking again.`}</p>
          <pre className="max-h-60 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg select-text">{asking.rest.map((w) => w.sql).join(connection.engine === "sqlserver" ? "\nGO\n" : ";\n\n")}</pre>
        </Confirm>
      )}
    </div>
  );
}
