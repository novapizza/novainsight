import { ChevronDown, ChevronRight, CircleAlert, Cog, Database, Eye, Folder, FolderOpen, KeyRound, Link2, LoaderCircle, RefreshCw, Table2 } from "lucide-react";
import { type KeyboardEvent, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Engine } from "./api";
import { count } from "./format";
import type { DatabaseName, Schema, Table } from "./sqlApi";
import { type Branch, branches, columnMark, allDatabases, DATABASE_NODE, databaseRows, MORE_NODE, opened, opensFirst, type Read, schemaNode, tableNode } from "./branches";

/** A schema lists this many tables. Jump finds the others. */
const LISTED = 500;
/** This many other databases show without asking. */
const DATABASES = 8;

const LINE = "flex h-7 w-full min-w-0 shrink-0 items-center gap-1.5 rounded-md px-1.5 text-left text-[11px] enabled:hover:bg-toolbar-hover disabled:text-fg-disabled";
/** What's inside a row: a step to the right, with a line that says whose it is. */
const INSIDE = "ml-[13px] flex flex-col gap-0.5 border-l border-line-subtle pl-1";
const NOTE = "px-1.5 py-1 text-[11px]";

const Arrow = ({ open }: { open: boolean }) => (open ? <ChevronDown size={12} className="shrink-0" /> : <ChevronRight size={12} className="shrink-0" />);

interface Props {
  /** The connection's, to remember what was open. */
  url: string;
  engine: Engine;
  /** The open database. Empty until the server has told. */
  database: string;
  /** null while it's being read. */
  schema: Schema | null;
  /** Why the open database couldn't be opened or read. */
  failed?: string;
  /** null until the server has told, or when it won't. */
  databases: DatabaseName[] | null;
  /** The schemas read one by one: the server's own. */
  read: Record<string, Read>;
  onRead: (schema: string) => void;
  onRefresh: () => void;
  onDatabase: (name: string) => void;
  /** The database that's being tried, before it takes the open one's place. */
  trying: string | null;
  /** Why a database couldn't be opened, by name. */
  refused: Record<string, string>;
  /** `stays`: it was asked for twice, so its tab shouldn't make way for the next table. */
  onTable: (t: Table, stays?: boolean) => void;
}

/** Where on screen the row of a database stands, right before it's opened.
 *  Opening it folds the database that was open, which is often above it:
 *  without this its row would jump away from under the pointer. */
let held: { url: string; name: string; top: number } | null = null;

/** To call just before a database is opened, while its row is still where the user clicked it. */
export function holdDatabase(url: string, name: string) {
  const row = [...document.querySelectorAll<HTMLElement>("[data-database]")].find((r) => r.dataset.database === name);
  held = row ? { url, name, top: row.getBoundingClientRect().top } : null;
}

/** A connection's databases, schemas, tables and columns. Each opens when it's asked to. */
export function Tree({ url, engine, database, schema, failed = "", databases, read, onRead, onRefresh, onDatabase, trying, refused, onTable }: Props) {
  const list = useMemo(() => (schema ? branches(schema, engine, read) : []), [schema, engine, read]);
  const kept = useMemo(() => (database ? opened.get(url, database) : null), [url, database]);
  const [chosen, setChosen] = useState<Set<string> | null>(null);
  const open = useMemo(() => chosen ?? new Set(kept ?? opensFirst(list)), [chosen, kept, list]);
  /** Whether every database is listed. That's the same whichever of them is open. */
  const [all, setAll] = useState(() => allDatabases.get(url));
  const toggle = (node: string) => {
    if (node === MORE_NODE) return allDatabases.set(url, !all), setAll(!all);
    const next = new Set(open);
    if (!next.delete(node)) next.add(node);
    setChosen(next);
    if (database) opened.set(url, database, next);
  };

  // A schema of the server's own is read when it's first looked into, and again after a refresh.
  useEffect(() => {
    for (const b of list) if (b.tables === null && read[b.name] === undefined && open.has(schemaNode(b.name)) && open.has(DATABASE_NODE)) onRead(b.name);
  }, [list, read, open, onRead]);

  const keys = (e: KeyboardEvent<HTMLDivElement>) => {
    const at = (e.target as HTMLElement).closest<HTMLElement>("[data-row]");
    if (!at || e.altKey || e.ctrlKey || e.metaKey) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const rows = [...e.currentTarget.querySelectorAll<HTMLElement>("[data-row]:not(:disabled)")];
      const next = rows[rows.indexOf(at) + (e.key === "ArrowDown" ? 1 : -1)];
      if (!next) return;
      e.preventDefault();
      next.focus();
    } else if ((e.key === "ArrowRight" || e.key === "ArrowLeft") && at.dataset.node && (at.dataset.node === MORE_NODE ? all : open.has(at.dataset.node)) !== (e.key === "ArrowRight")) {
      e.preventDefault();
      toggle(at.dataset.node);
    }
  };

  const rows = databaseRows(databases, database);
  const others = rows.filter((d) => !d.current);
  // Each stays where it is in the list, also the open one, and the same ones
  // are listed whichever is open: nothing moves when another is opened.
  const shown = all ? rows : rows.filter((d, i) => d.current || i < DATABASES);
  const hidden = rows.length - shown.length;
  const empty = schema !== null && !schema.tables.length;

  const here = useRef<HTMLDivElement>(null);
  /** Where on screen the open database's row has to stay while its schemas are read. */
  const pin = useRef<number | null>(null);
  /** Room at the end of the sidebar, for when the list is too short to scroll that far. */
  const room = useRef<HTMLDivElement | null>(null);
  useLayoutEffect(() => {
    const was = held;
    held = null;
    if (was && was.url === url && was.name === database) pin.current = was.top;
    // Else it's brought in view, however long the list. Newer browsers answer
    // with a promise, which an effect may not return.
    else if (pin.current === null) void here.current?.scrollIntoView({ block: "nearest" });
    const scroller = here.current?.closest("nav");
    // Once the user scrolls, the list is theirs.
    const free = () => void (pin.current = null);
    scroller?.addEventListener("wheel", free, { passive: true });
    scroller?.addEventListener("touchmove", free, { passive: true });
    return () => {
      scroller?.removeEventListener("wheel", free);
      scroller?.removeEventListener("touchmove", free);
      room.current?.remove();
      room.current = null;
    };
  }, []);
  // After every change, since each of them can move the row: first the open
  // database folds, then this one fills with its schemas.
  useLayoutEffect(() => {
    const row = here.current;
    const scroller = row?.closest("nav");
    if (pin.current !== null && row && scroller) {
      const spare = (room.current ??= scroller.appendChild(Object.assign(document.createElement("div"), { className: "shrink-0" })));
      spare.style.height = "0px";
      const wanted = row.getBoundingClientRect().top + scroller.scrollTop - pin.current;
      const most = scroller.scrollHeight - scroller.clientHeight;
      if (wanted > most) spare.style.height = `${wanted - most}px`;
      scroller.scrollTop = Math.max(0, wanted);
    }
    // What changes after it's read is the user's doing.
    if (schema || failed) pin.current = null;
  });

  const table = (t: Table) => {
    const node = tableNode(t);
    const wide = open.has(node);
    return (
      <div key={t.id} className="flex flex-col gap-0.5">
        <div className="flex items-center">
          <button aria-label={`${wide ? "Hide" : "Show"} the columns of ${t.name}`} aria-expanded={wide} onClick={() => toggle(node)} className="flex h-7 w-4 shrink-0 items-center justify-center rounded-md hover:text-fg"><Arrow open={wide} /></button>
          <button data-row data-node={node} title={t.name} onClick={() => onTable(t)} onDoubleClick={() => onTable(t, true)} className={`${LINE} flex-1 px-1!`}>
            {t.kind === "view" ? <Eye size={14} className="shrink-0" /> : <Table2 size={14} className="shrink-0" />}
            <span className="min-w-0 flex-1 truncate">{t.name}</span>
            <span className="text-[10px] tabular-nums">{t.kind !== "table" ? t.kind : t.rows === null ? "" : count(t.rows)}</span>
          </button>
        </div>
        {wide && (
          <div className={`${INSIDE} ml-[7px]!`}>
            {t.columns.map((c) => {
              const mark = schema && columnMark(schema, t, c.num);
              return (
                <div key={c.num} title={`${c.name}, ${c.type}${mark === "key" ? ", in the primary key" : mark === "link" ? ", points at another table" : ""}`} className="flex h-6 shrink-0 items-center gap-1.5 px-1.5 font-mono text-[10px]">
                  <span className="flex w-3 shrink-0 justify-center">{mark === "key" ? <KeyRound size={11} /> : mark === "link" ? <Link2 size={11} /> : null}</span>
                  <span className="min-w-0 flex-1 truncate text-fg">{c.name}</span>
                  <span className="max-w-[45%] shrink-0 truncate">{c.type}</span>
                </div>
              );
            })}
            {!t.columns.length && <p className={NOTE}>No columns you can see.</p>}
          </div>
        )}
      </div>
    );
  };

  const inside = (b: Branch) => {
    const state = read[b.name];
    if (b.tables === null) {
      if (state && typeof state === "object" && "failed" in state) {
        return (
          <p role="alert" className={`${NOTE} select-text`}>
            Couldn’t read this schema. {state.failed} <button className="text-fg underline" onClick={() => onRead(b.name)}>Try again</button>
          </p>
        );
      }
      return <p className={NOTE}>Reading…</p>;
    }
    if (!b.tables.length) return <p className={NOTE}>No tables here.</p>;
    return (
      <>
        {b.tables.slice(0, LISTED).map(table)}
        {b.tables.length > LISTED && <p className={NOTE}>And {count(b.tables.length - LISTED)} more. Jump to one by name.</p>}
      </>
    );
  };

  const branch = (b: Branch) => {
    const node = schemaNode(b.name);
    const wide = open.has(node);
    return (
      <div key={b.name} className="flex flex-col gap-0.5">
        <button data-row data-node={node} aria-expanded={wide} title={b.system ? `${b.name}, the server’s own` : b.name} onClick={() => toggle(node)} className={LINE}>
          <Arrow open={wide} />
          {b.system ? <Cog size={14} className="shrink-0" /> : wide ? <FolderOpen size={14} className="shrink-0" /> : <Folder size={14} className="shrink-0" />}
          <span className={`min-w-0 flex-1 truncate ${b.system ? "" : "text-fg"}`}>{b.name}</span>
          {b.tables && <span className="text-[10px] tabular-nums">{count(b.tables.length)}</span>}
        </button>
        {wide && <div className={INSIDE}>{inside(b)}</div>}
      </div>
    );
  };

  return (
    <div role="group" aria-label="Databases, schemas and tables" onKeyDown={keys} className="flex flex-col gap-0.5 pt-1">
      {shown.map((d) => d.current ? (
        <div key={d.name} className="flex shrink-0 flex-col gap-0.5">
          <div ref={here} className="group relative shrink-0">
            <button data-row data-node={DATABASE_NODE} aria-expanded={open.has(DATABASE_NODE)} title={database ? `${database}, the open database` : undefined} onClick={() => toggle(DATABASE_NODE)} className={`${LINE} pr-7!`}>
              <Arrow open={open.has(DATABASE_NODE)} />
              <Database size={14} className="shrink-0" />
              <span className="min-w-0 flex-1 truncate font-semibold text-fg">{database || "Connecting…"}</span>
            </button>
            <button aria-label="Refresh the schemas and tables" title="Refresh the schemas and tables" disabled={!schema} onClick={onRefresh} className="absolute top-0.5 right-0.5 flex size-6 items-center justify-center rounded-md enabled:hover:text-fg disabled:text-fg-disabled"><RefreshCw size={13} /></button>
          </div>
          {open.has(DATABASE_NODE) && (
            <div className={INSIDE}>
              {schema ? list.map(branch) : failed ? <p role="alert" className={`${NOTE} select-text`}>Couldn’t open this database. {failed}</p> : database && <p className={NOTE}>Reading…</p>}
              {schema?.more && <p className={`${NOTE} text-warning-text`}>This database is very big. Some tables or columns aren’t listed.</p>}
              {empty && <p className={NOTE}>{others.some((d) => d.open) ? `${database} has no tables you can see. The server has other databases.` : "This database has no tables you can see."}</p>}
            </div>
          )}
        </div>
      ) : (
        <div key={d.name} className="flex shrink-0 flex-col gap-0.5">
          <button data-row data-database={d.name} disabled={!d.open || trying !== null} aria-busy={trying === d.name} title={!d.open ? `You can’t connect to ${d.name}` : refused[d.name] ? `Try ${d.name} again` : `Open ${d.name}`} onClick={() => onDatabase(d.name)} className={LINE}>
            {trying === d.name ? <LoaderCircle size={12} className="shrink-0 motion-safe:animate-spin" /> : <ChevronRight size={12} className="shrink-0" />}
            {refused[d.name] ? <CircleAlert size={14} className="shrink-0 text-danger-text" /> : <Database size={14} className="shrink-0" />}
            <span className="min-w-0 flex-1 truncate">{d.name}</span>
            {d.system && <span className="text-[10px]">system</span>}
          </button>
          {refused[d.name] && <p role="alert" className={`${INSIDE} ${NOTE} select-text`}>Couldn’t open it. {refused[d.name]}</p>}
        </div>
      ))}
      {(hidden > 0 || (all && rows.length > DATABASES + 1)) && (
        <button data-row data-node={MORE_NODE} aria-expanded={all} onClick={() => toggle(MORE_NODE)} className={LINE}>
          <Arrow open={all} />
          <span className="min-w-0 flex-1 truncate">{all ? "Fewer databases" : `${count(hidden)} more ${hidden === 1 ? "database" : "databases"}`}</span>
        </button>
      )}
    </div>
  );
}
