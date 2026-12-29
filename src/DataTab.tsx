import { Play, Square, SquareTerminal, Waypoints } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { Engine, Server } from "./api";
import { Editor, type EditorHandle, runKey } from "./Editor";
import { ACCENT_BUTTON, BUTTON, type Message } from "./parts";
import { ResultArea, ResultTools, Status, useResults, type What } from "./Results";
import { firstRows, offsetOf } from "./sql";
import type { Schema, Table } from "./sqlApi";

interface Props {
  /** The connection the tabs of tables share. It only reads. null until it's open. */
  db: Server | null;
  /** Why that connection couldn't be opened. */
  failed: string;
  engine: Engine;
  schema: Schema | null;
  table: Table;
  /** Behind another tab. It keeps its rows. */
  hidden: boolean;
  /** The user started working in it, so it shouldn't make way for the next table. */
  onKeep: () => void;
  /** Puts its statement in the Query tab, which can write and hold a transaction. */
  onEdit: (sql: string) => void;
  say: (m: Message) => void;
}

/** A table's first rows, and the statement that read them. The statement can
 *  be changed and run again here, on a connection that only reads: to look
 *  closer, not to write. Nothing goes to the Query tab unless it's asked to. */
export function DataTab({ db, failed, engine, schema, table, hidden, onKeep, onEdit, say }: Props) {
  const editor = useRef<EditorHandle>(null);
  const sql = useMemo(() => firstRows(table, engine), [table, engine]);
  const [changed, setChanged] = useState(false);
  const r = useResults({
    db,
    engine,
    schema,
    say,
    readsOnly: "A table’s tab only reads. Open this in Query to change data.",
    onWrong(what, e) {
      if (e.position && what.from !== null) editor.current?.fail(what.from + offsetOf(what.sql, e.position), e.message);
    },
  });
  const chosen = (): What => editor.current?.chosen() ?? { sql, from: null };
  const runChosen = () => {
    if (!db || r.running) return;
    const { list, refused } = editor.current?.script() ?? { list: [] };
    if (refused) r.refuse(refused);
    else r.start(list.length ? list : { sql, from: null });
  };
  /** The connection the rows were asked on, so they're asked once. */
  const begun = useRef<number | null>(null);
  useEffect(() => {
    if (!db || begun.current === db.id) return;
    begun.current = db.id;
    r.start({ sql, from: null });
  }, [db]);
  // Changing the statement, filtering, sorting and walking are work that the next table shouldn't wipe away.
  const used = changed || r.filter !== "" || r.sort !== null || r.trail !== null;
  useEffect(() => {
    if (used) onKeep();
  }, [used]);

  return (
    <div role="tabpanel" aria-label={table.name} hidden={hidden} className={hidden ? "" : "flex min-h-0 flex-1 flex-col"}>
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2.5 border-b border-line bg-toolbar p-2.5">
        {r.running ? <button className={BUTTON} disabled={r.stopping} onClick={r.stop}><Square size={16} /> Stop</button> : <button className={ACCENT_BUTTON} disabled={!db} title="Run the statement below again. It only reads." onClick={runChosen}><Play size={16} /> Run</button>}
        <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{r.running ? "Esc" : runKey}</kbd>
        <button className={BUTTON} disabled={!db || r.running || r.planning} title="See how the server would run it, without running it" onClick={() => r.explain(chosen())}><Waypoints size={16} /> Explain</button>
        <Status r={r} failed={failed} />
        <div className="ml-auto flex items-center gap-3">
          <ResultTools r={r} />
          <button className={BUTTON} title="Put this statement in the Query tab, which can write and hold a transaction" onClick={() => onEdit(chosen().sql)}><SquareTerminal size={16} /> Open in Query</button>
        </div>
      </div>
      <Editor ref={editor} small engine={engine} text={sql} schema={schema} onChange={(text) => setChanged(text !== sql)} onRun={runChosen} onStop={r.stop} />
      <ResultArea r={r} failed={failed} idle="" />
    </div>
  );
}
