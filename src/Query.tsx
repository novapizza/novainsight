import { Bookmark, Eye, Pencil, SquareTerminal, Table2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Connection, Server } from "./api";
import { databasesOf, firstDatabase, type Read } from "./branches";
import { DataTab } from "./DataTab";
import { BUTTON, type Message, ROW } from "./parts";
import type { SavedQuery } from "./queries";
import { QueryTab, type QueryTabHandle } from "./QueryTab";
import { known } from "./search";
import { tableName } from "./sql";
import { type DatabaseName, type Schema, sqlApi } from "./sqlApi";
import { close, keep, noTabs, openTable, QUERY, show, type Tabs } from "./tabs";
import { holdDatabase, Tree } from "./Tree";

/** Something to open here. A new `n` makes it a new wish. */
export interface Wish {
  n: number;
  url: string;
  table?: number;
  sql?: string;
  saved?: SavedQuery;
}

interface Props {
  connection: Connection;
  /** Another database on the connection's server than its address names. */
  database: string | null;
  /** Asks for another database. This screen then closes and opens again in it. */
  onDatabase: (name: string | null) => void;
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

const TAB = "flex h-8 min-w-0 shrink-0 items-center gap-1.5 border-b-2 px-2.5 text-[11px]";

/** The Query screen: a connection, the tree of what it holds, and the tabs. */
export function Query({ connection, database, onDatabase, hidden = false, wish, sidebar, onTransaction, queries, onQueries, inMemory, say }: Props) {
  const production = connection.env === "Production";
  const [db, setDb] = useState<Server | null>(null);
  const [failed, setFailed] = useState("");
  const [schema, setSchema] = useState<Schema | null>(null);
  // The server's databases are the same from each of them, so the list stays while another one opens.
  const [databases, setDatabases] = useState<DatabaseName[] | null>(() => databasesOf.get(connection.url) ?? null);
  /** The database that's being tried, and why others couldn't be opened. */
  const [trying, setTrying] = useState<string | null>(null);
  const [refused, setRefused] = useState<Record<string, string>>({});
  /** Tables of the schemas that are read one at a time: the server's own. */
  const [read, setRead] = useState<Record<string, Read>>({});
  const [tabs, setTabs] = useState<Tabs>(noTabs);
  /** A second connection, which only reads, for the tabs of tables: they then
   *  neither wait for the statement that's running nor end up in its transaction. */
  const [reader, setReader] = useState<Server | null>(null);
  const [readerFailed, setReaderFailed] = useState("");
  /** The same, for what isn't drawn from it. */
  const reading = useRef<Server | null>(null);
  const query = useRef<QueryTabHandle>(null);

  const load = useCallback((id: number) => sqlApi.schema(id).then((s) => {
    // Search and Jump know a connection by the database its address leads to.
    if (database === null) known.set(connection.url, s), firstDatabase.set(connection.url, s.database);
    setRead({});
    setSchema(s);
    // The second connection follows rows by what it knows itself.
    if (reading.current) sqlApi.schema(reading.current.id).catch(() => {});
  }, (e) => say({ kind: "error", text: "Couldn’t read the tables", reason: String(e) })), [say, connection.url, database]);
  const readSchema = useCallback((name: string) => {
    if (!db) return;
    setRead((r) => ({ ...r, [name]: "reading" }));
    sqlApi.tablesIn(db.id, name).then((tables) => setRead((r) => (r[name] === "reading" ? { ...r, [name]: tables } : r)), (e) => setRead((r) => (r[name] === "reading" ? { ...r, [name]: { failed: String(e) } } : r)));
  }, [db]);

  useEffect(() => {
    let live = true;
    const opened = sqlApi.open(connection.url, production, database);
    opened.then((s) => {
      if (!live) return;
      setDb(s);
      void load(s.id);
      // Without them the tree shows the one database that's open.
      sqlApi.databases(s.id).then((l) => {
        databasesOf.set(connection.url, l);
        if (live) setDatabases(l);
      }, () => {});
    }, (e) => live && setFailed(String(e)));
    return () => {
      live = false;
      opened.then((s) => sqlApi.close(s.id), () => {});
    };
  }, [connection, production, database, load]);

  // The second connection opens with the first table, and then stays.
  const [wanted, setWanted] = useState(false);
  if (tabs.data.length > 0 && !wanted) setWanted(true);
  useEffect(() => {
    if (!wanted) return;
    let live = true;
    // It reads the tables once: only then can its columns and rows be followed.
    const opened = sqlApi.open(connection.url, true, database).then((s) => sqlApi.schema(s.id).then(() => s, () => s));
    opened.then((s) => {
      if (!live) return;
      reading.current = s;
      setReader(s);
    }, (e) => live && setReaderFailed(String(e)));
    return () => {
      live = false;
      reading.current = null;
      opened.then((s) => sqlApi.close(s.id), () => {});
    };
  }, [wanted, connection, database]);

  const shown = useRef(true);
  useEffect(() => {
    shown.current = true;
    return () => void (shown.current = false);
  }, []);
  /** Signs in to another database first, and only then leaves this one: a
   *  database that refuses then costs nothing that's open here. */
  const tryDatabase = (name: string) => {
    if (trying !== null) return;
    setTrying(name);
    setRefused(({ [name]: _, ...rest }) => rest);
    sqlApi.open(connection.url, true, name).then((s) => {
      sqlApi.close(s.id).catch(() => {});
      if (!shown.current) return;
      setTrying(null);
      // Its row should still be under the pointer when it's the open one.
      holdDatabase(connection.url, name);
      onDatabase(name === firstDatabase.get(connection.url) ? null : name);
    }, (e) => {
      if (!shown.current) return;
      setTrying(null);
      setRefused((r) => ({ ...r, [name]: String(e) }));
    });
  };

  const mine = useMemo(() => queries.filter((q) => q.connection === connection.url), [queries, connection.url]);
  const toQuery = (then: (tab: QueryTabHandle) => void) => {
    setTabs((t) => show(t, QUERY));
    if (query.current) then(query.current);
  };

  const granted = useRef(0);
  useEffect(() => {
    if (!wish || granted.current === wish.n) return;
    // The editor takes SQL and saved queries itself. It only has to be in front.
    if (wish.table === undefined) {
      granted.current = wish.n;
      return setTabs((t) => show(t, QUERY));
    }
    if (!db || !schema) return;
    granted.current = wish.n;
    const t = schema.tables.find((x) => x.id === wish.table);
    if (t) setTabs((tabs) => openTable(tabs, t));
    else say({ kind: "error", text: "This table is gone", reason: "Refresh the tables to see what’s there now." });
  }, [wish, db, schema]);

  /** With the schemas read since, so the editor completes their names too. */
  const completed = useMemo(() => {
    const extra = Object.values(read).flatMap((r) => (Array.isArray(r) ? r : []));
    return schema && extra.length ? { ...schema, tables: [...schema.tables, ...extra] } : schema;
  }, [schema, read]);
  const front = tabs.front;

  return (
    <main hidden={hidden} className={hidden ? "" : "flex min-w-0 flex-1 flex-col bg-content"}>
      {sidebar && createPortal(
        <>
          {mine.length > 0 && (
            <div className="flex flex-col gap-0.5">
              <h2 className="px-2.5 pt-2 pb-1 font-semibold text-fg">Saved queries</h2>
              {mine.map((q) => (
                <div key={q.id} className="group relative">
                  <button onClick={() => toQuery((tab) => tab.open(q))} className={`${ROW} h-7 pr-8! hover:bg-toolbar-hover`}>
                    <Bookmark size={14} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{q.name}</span>
                  </button>
                  <button aria-label={`Edit ${q.name}`} onClick={() => query.current?.rename(q)} className="absolute top-0.5 right-1.5 flex size-6 items-center justify-center rounded-md opacity-0 group-hover:opacity-100 hover:text-fg focus-visible:opacity-100"><Pencil size={14} /></button>
                </div>
              ))}
            </div>
          )}
          {(!failed || database !== null) && <Tree url={connection.url} engine={connection.engine} database={schema?.database ?? database ?? firstDatabase.get(connection.url) ?? ""} schema={schema} failed={failed} databases={databases} read={read} onRead={readSchema} onRefresh={() => db && void load(db.id)} onDatabase={tryDatabase} trying={trying} refused={refused} onTable={(t, stays) => setTabs((tabs) => openTable(tabs, t, stays))} />}
        </>,
        sidebar,
      )}
      <div role="tablist" aria-label="Query and tables" className="flex shrink-0 overflow-x-auto border-b border-line bg-toolbar px-1">
        <button role="tab" aria-selected={front === QUERY} onClick={() => setTabs((t) => show(t, QUERY))} className={`${TAB} ${front === QUERY ? "border-accent text-fg" : "border-transparent hover:text-fg"}`}>
          <SquareTerminal size={14} className="shrink-0" />
          Query
        </button>
        {tabs.data.map((t) => {
          const name = tableName(t.table, connection.engine);
          return (
            <div key={t.id} className={`flex shrink-0 items-center border-b-2 ${front === t.id ? "border-accent text-fg" : "border-transparent hover:text-fg"}`}>
              <button role="tab" aria-selected={front === t.id} title={t.kept ? name : `${name}. The next table you open takes this tab. Double-click to keep it.`} onClick={() => setTabs((tabs) => show(tabs, t.id))} onDoubleClick={() => setTabs((tabs) => keep(tabs, t.id))} onAuxClick={(e) => e.button === 1 && setTabs((tabs) => close(tabs, t.id))} className={`${TAB} max-w-[220px] border-b-0! pr-1!`}>
                {t.table.kind === "view" ? <Eye size={14} className="shrink-0" /> : <Table2 size={14} className="shrink-0" />}
                <span className={`truncate ${t.kept ? "" : "italic"}`}>{name}</span>
              </button>
              <button aria-label={`Close ${name}`} onClick={() => setTabs((tabs) => close(tabs, t.id))} className="mr-1 flex size-5 items-center justify-center rounded-md hover:bg-toolbar-hover hover:text-fg"><X size={12} /></button>
            </div>
          );
        })}
      </div>
      <QueryTab
        ref={query}
        connection={connection}
        database={database}
        db={db}
        failed={failed}
        back={database !== null && <button className={BUTTON} onClick={() => onDatabase(null)}>Go back to {firstDatabase.get(connection.url) ?? "the first database"}</button>}
        schema={completed}
        hidden={hidden || front !== QUERY}
        wish={wish && wish.table === undefined ? wish : null}
        onTransaction={onTransaction}
        onChanged={() => db && void load(db.id)}
        queries={queries}
        onQueries={onQueries}
        inMemory={inMemory}
        say={say}
      />
      {tabs.data.map((t) => (
        <DataTab key={t.id} db={reader} failed={readerFailed} engine={connection.engine} schema={schema} table={t.table} hidden={front !== t.id} onKeep={() => setTabs((tabs) => keep(tabs, t.id))} onEdit={(sql) => toQuery((tab) => tab.put(sql))} say={say} />
      ))}
    </main>
  );
}
