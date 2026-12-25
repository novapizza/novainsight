import { Clock, Copy, Eye, EyeOff, Lock, LockOpen, Plus, RefreshCw, RotateCcw, Search, Trash2, Undo2 } from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type Change, type Environment, type Found, keysApi as api, type KeyView, type Row, type Server, TYPES, type Version } from "./api";
import { typeLabel } from "./colours";
import { compare, type Draft, invert, type Note, parseSpan, pathLabel, problem, same, span, toChanges } from "./edits";
import { bytes, count } from "./format";
import { ACCENT_BUTTON, BUTTON, Confirm, DANGER_BUTTON, FIELD, ICON_BUTTON, type Message, ROW } from "./parts";

const kindIndex = (kind: string) => Math.max(0, TYPES.indexOf(kind as (typeof TYPES)[number]) >= 0 ? TYPES.indexOf(kind as (typeof TYPES)[number]) : 7);
const kindColour = (kind: string) => `var(--color-kind-${TYPES[kindIndex(kind)]})`;
const kindLabel = (kind: string) => (kindIndex(kind) === 7 ? kind : typeLabel(kindIndex(kind)));
const short = (v: string | null) => (v === null ? "nothing" : v.length > 60 ? `${v.slice(0, 60)}…` : v || "empty");

/** Unsaved edits by server and key, kept while the app is open. */
const kept = new Map<string, Record<string, Draft>>();

interface Props {
  server: Server;
  env: Environment;
  readOnly: boolean;
  onReadOnly: (on: boolean) => void;
  search: string;
  onSearch: (text: string) => void;
  open: string | null;
  onOpen: (key: string) => void;
  say: (m: Message) => void;
  /** History is kept only while the app is open. */
  inMemory: boolean;
}

type Asking = { what: "write"; changes: Change[] } | { what: "delete" } | { what: "expiry" } | { what: "unlock" } | { what: "restore"; version: Version } | { what: "clear" } | null;

export function Keys({ server, env, readOnly, onReadOnly, search, onSearch, open, onOpen, say, inMemory }: Props) {
  const fail = useCallback((text: string) => (e: unknown) => say({ kind: "error", text, reason: String(e) }), [say]);

  // The list
  const [found, setFound] = useState<Found | null>(null);
  const [searching, setSearching] = useState(false);
  const [refind, setRefind] = useState(0);
  const newest = useRef(0);
  const find = useCallback(
    (from: string | null) => {
      const mine = ++newest.current;
      setSearching(true);
      api
        .find(server.id, search.trim(), from)
        .then((f) => {
          if (mine !== newest.current) return;
          setFound((old) => {
            if (!from || !old) return f;
            // SCAN may return a key twice.
            const seen = new Set(old.keys.map((k) => k.key));
            return { keys: [...old.keys, ...f.keys.filter((k) => !seen.has(k.key))], next: f.next };
          });
        })
        .catch((e) => mine === newest.current && fail("Couldn’t search keys")(e))
        .finally(() => mine === newest.current && setSearching(false));
    },
    [server.id, search, fail],
  );
  useEffect(() => {
    const t = setTimeout(() => find(null), 200);
    return () => clearTimeout(t);
  }, [find, refind]);

  // Unsaved edits
  const [drafts, setDrafts] = useState<Record<string, Draft>>(() => kept.get(server.name) ?? {});
  useEffect(() => void kept.set(server.name, drafts), [server.name, drafts]);

  return (
    <div className="flex min-h-0 min-w-0 flex-1">
      <section aria-label="Keys" className="flex w-72 shrink-0 flex-col border-r border-line bg-toolbar">
        <label className="relative m-2.5 flex items-center">
          <Search size={16} className="absolute left-[7px] text-fg-tertiary" />
          <input aria-label="Search keys" value={search} onChange={(e) => onSearch(e.target.value)} placeholder="Part of a name, or cache:*" spellCheck={false} className={`${FIELD} h-8 w-full pl-7.5!`} />
        </label>
        <div className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-auto px-2.5 pb-2.5">
          {found?.keys.map((k) => (
            <button key={k.key} aria-current={k.key === open} onClick={() => onOpen(k.key)} className={`${ROW} h-7 ${k.key === open ? "bg-accent text-on-accent" : "hover:bg-toolbar-hover"}`}>
              <span aria-label={kindLabel(k.kind)} role="img" className="size-2.5 shrink-0 rounded-[3px]" style={{ background: kindColour(k.kind) }} />
              <span className="min-w-0 flex-1 truncate font-mono">{k.key}</span>
              {drafts[k.key] && <span role="img" aria-label="Unsaved edits" className="size-1.5 shrink-0 rounded-full bg-warning-text" />}
            </button>
          ))}
          {found && !found.keys.length && !searching && <p className="p-2.5">{found.next ? "No match yet. This database is big, so keep looking." : search ? "No keys match" : "This database has no keys"}</p>}
          {found?.next && (
            <button className={`${BUTTON} mt-2`} disabled={searching} onClick={() => find(found.next)}>
              {searching ? "Looking…" : found.keys.length ? "Show more" : "Keep looking"}
            </button>
          )}
        </div>
      </section>
      {open === null ? (
        <div className="flex flex-1 items-center justify-center bg-content">Pick a key to see what’s in it</div>
      ) : (
        <KeyPage
          key={open}
          {...{ server, env, readOnly, onReadOnly, say, inMemory, fail }}
          name={open}
          draft={drafts[open] ?? {}}
          setDraft={(change) =>
            setDrafts((all) => {
              const { [open]: old = {}, ...rest } = all;
              const next = change(old);
              return Object.keys(next).length ? { ...rest, [open]: next } : rest;
            })
          }
          onGone={() => setRefind((n) => n + 1)}
        />
      )}
    </div>
  );
}

interface PageProps extends Pick<Props, "server" | "env" | "readOnly" | "onReadOnly" | "say" | "inMemory"> {
  name: string;
  draft: Draft;
  setDraft: (change: (d: Draft) => Draft) => void;
  fail: (text: string) => (e: unknown) => void;
  onGone: () => void;
}

function KeyPage({ server, env, readOnly, onReadOnly, say, inMemory, fail, name, draft, setDraft, onGone }: PageProps) {
  /** undefined while loading, null when the key doesn't exist. */
  const [live, setLive] = useState<KeyView | null | undefined>();
  const [versions, setVersions] = useState<Version[]>([]);
  const [watching, setWatching] = useState(false);
  const [past, setPast] = useState<{ version: Version; view: KeyView | null } | null>(null);
  const [before, setBefore] = useState<KeyView | null>(null);
  /** The newest saved version, undefined until it's read. */
  const [saved, setSaved] = useState<KeyView | null | undefined>();
  const [asking, setAsking] = useState<Asking>(null);
  const [busy, setBusy] = useState(false);
  const newest = useRef(0);

  const load = useCallback(() => {
    const mine = ++newest.current;
    return Promise.all([api.read(server.id, name), api.history(server.id, name)])
      .then(([view, h]) => {
        if (mine !== newest.current) return;
        setLive(view);
        setVersions(h.versions);
        setWatching(h.watching);
      })
      .catch((e) => mine === newest.current && fail("Couldn’t read this key")(e));
  }, [server.id, name, fail]);
  useEffect(() => {
    void load();
    return () => void newest.current++;
  }, [load]);
  useEffect(() => api.onChange((s, k) => s === server.name && k === name && void load()), [load, server.name, name]);

  const newestSaved = versions.at(-1);
  useEffect(() => {
    setSaved(undefined);
    if (!newestSaved) return;
    if (newestSaved.gone) return setSaved(null);
    let current = true;
    api.version(server.id, name, newestSaved.id).then((v) => current && setSaved(v), () => {});
    return () => {
      current = false;
    };
  }, [server.id, name, newestSaved?.id, newestSaved?.gone]);
  // Without a watch, others can change the key after the newest saved version.
  const drifted = saved !== undefined && live !== undefined && !same(saved, live);

  // What to compare with: the version before the one on screen.
  const at = past ? versions.findIndex((v) => v.id === past.version.id) : versions.length - (drifted ? 0 : 1);
  const beforeId = at > 0 ? versions[at - 1].id : null;
  useEffect(() => {
    setBefore(null);
    if (beforeId === null) return;
    let current = true;
    api.version(server.id, name, beforeId).then((v) => current && setBefore(v), () => {});
    return () => {
      current = false;
    };
  }, [server.id, name, beforeId]);

  const view = past ? past.view : live;
  const changes = useMemo(() => (live ? toChanges(live.rows, draft) : []), [live, draft]);
  const wrong = live ? changes.some((c) => c.now !== null && problem(live.kind, c.now)) : false;
  const production = env === "Production";
  const canEdit = !readOnly && !past && !!live && !busy;

  /** Runs one write, then shows the key as it is, whatever came of it. */
  const act = async (failed: string, work: () => Promise<unknown>) => {
    setAsking(null);
    setBusy(true);
    try {
      await work();
      return true;
    } catch (e) {
      fail(failed)(e);
      return false;
    } finally {
      setPast(null);
      await load();
      setBusy(false);
    }
  };
  const write = async (list: Change[], undoing = false) => {
    if (!(await act(undoing ? "Couldn’t undo" : "Couldn’t write", () => api.edit(server.id, name, list)))) return;
    if (!undoing) setDraft((d) => Object.fromEntries(Object.entries(d).filter(([id, v]) => list.find((c) => c.id === id)?.now !== v)));
    say(undoing ? { kind: "done", text: "Undone" } : { kind: "done", text: list.length === 1 ? "1 change written" : `${list.length} changes written`, reason: name, undo: () => void write(invert(list), true) });
  };
  const showVersion = (v: Version) => {
    if (v.id === newestSaved?.id && !drifted) return setPast(null);
    if (v.gone) return setPast({ version: v, view: null });
    api.version(server.id, name, v.id).then((view) => setPast({ version: v, view }), fail("Couldn’t open this version"));
  };
  const setRow = useCallback((id: string, value: string | null | undefined) => setDraft(({ [id]: _, ...rest }) => (value === undefined ? rest : { ...rest, [id]: value })), [setDraft]);

  if (live === undefined) return <div className="flex-1 bg-content" />;

  return (
    <div className="flex min-w-0 flex-1 flex-col bg-content">
      <div className="flex shrink-0 flex-wrap items-center gap-3 border-b border-line bg-toolbar p-2.5">
        {live && (
          <button className={BUTTON} disabled={!canEdit} onClick={() => setAsking({ what: "expiry" })}>
            <Clock size={16} /> {live.ttl === null ? "Never expires" : `Expires in ${span(live.ttl)}`}
          </button>
        )}
        <button className={BUTTON} disabled={!watching && (!live || live.big)} aria-pressed={watching} onClick={() => api.watch(server.id, name, !watching).then(() => (setWatching(!watching), setTimeout(() => void load(), 300)), fail("Couldn’t watch this key"))}>
          {watching ? <EyeOff size={16} /> : <Eye size={16} />} {watching ? "Stop watching" : live?.big ? "Too big to watch" : "Watch"}
        </button>
        <button className={`${ICON_BUTTON} ml-auto`} aria-label="Copy key name" onClick={() => navigator.clipboard.writeText(name).then(() => say({ kind: "done", text: "Key name copied" }), fail("Couldn’t copy"))}><Copy size={16} /></button>
        <button className={ICON_BUTTON} aria-label="Refresh" onClick={() => void load()}><RefreshCw size={16} /></button>
        <button className={DANGER_BUTTON} disabled={!canEdit || live?.big} onClick={() => setAsking({ what: "delete" })}><Trash2 size={16} /> Delete</button>
        {production && (readOnly ? <button className={BUTTON} onClick={() => setAsking({ what: "unlock" })}><Lock size={16} /> Read only</button> : <button className={BUTTON} onClick={() => onReadOnly(true)}><LockOpen size={16} className="text-warning-text" /> Lock again</button>)}
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-4">
        <div className="flex min-h-8 shrink-0 flex-wrap items-center gap-x-3 gap-y-2">
          <h2 className="font-mono text-sm break-all text-fg select-text">{name}</h2>
          {view && (
            <span className="flex items-center gap-1.5">
              <span className="size-2.5 rounded-[3px]" style={{ background: kindColour(view.kind) }} />
              {kindLabel(view.kind)}{view.bytes !== null && `, ${bytes(view.bytes)}`}
            </span>
          )}
          <div className="ml-auto flex items-center gap-3">
            {past ? (
              <>
                <span>As it was at {when(past.version.at)}</span>
                <button className={BUTTON} onClick={() => setPast(null)}>Back to now</button>
                {past.version.canRestore && <button className={ACCENT_BUTTON} disabled={readOnly || busy} onClick={() => setAsking({ what: "restore", version: past.version })}><RotateCcw size={16} /> Restore</button>}
              </>
            ) : (
              changes.length > 0 && (
                <>
                  <button className={BUTTON} disabled={busy} onClick={() => setDraft(() => ({}))}>Discard</button>
                  <button className={ACCENT_BUTTON} disabled={!canEdit || wrong} onClick={() => (production ? setAsking({ what: "write", changes }) : void write(changes))}>
                    {busy ? "Writing…" : `Write ${changes.length} ${changes.length === 1 ? "change" : "changes"}`}
                  </button>
                </>
              )
            )}
          </div>
        </div>
        {view === null || view === undefined ? (
          <p className="m-auto">{past ? "The key didn’t exist at this point" : versions.some((v) => v.canRestore) ? "This key doesn’t exist. Pick a version below to bring it back." : "This key doesn’t exist"}</p>
        ) : view.stream ? (
          <StreamView view={view} />
        ) : view.kind === "string" ? (
          <TextValue row={view.rows[0]} draft={past ? undefined : draft[""]} canEdit={canEdit} onChange={setRow} />
        ) : view.rows.length || !["json", "other"].includes(view.kind) ? (
          <RowsTable view={view} before={before} draft={past ? {} : draft} canEdit={canEdit} onChange={setRow} />
        ) : (
          <p className="m-auto">{view.big ? "This document is too big to show" : `NovaInsight can’t show the type ${view.kind} yet`}</p>
        )}
      </div>
      <History {...{ versions, watching, drifted, inMemory }} gone={live === null} shown={past ? past.version.id : drifted ? null : newestSaved?.id} onNow={() => setPast(null)} onPick={showVersion} onClear={() => setAsking({ what: "clear" })} />

      {asking?.what === "write" && (
        <Confirm title={`Write to production?`} action={`Write ${asking.changes.length} ${asking.changes.length === 1 ? "change" : "changes"}`} onCancel={() => setAsking(null)} onConfirm={() => void write(asking.changes)}>
          <ul className="flex max-h-72 flex-col gap-2 overflow-auto font-mono text-[11px]">
            {asking.changes.map((c) => (
              <li key={c.id} className="break-all">
                {live?.kind !== "string" && <span className="block text-fg">{live?.kind === "json" ? pathLabel(c.id) : c.id}</span>}
                {live?.kind === "set" ? (c.now === null ? "removed" : "added") : <>{short(c.was)} <span aria-label="becomes">→</span> <span className="text-fg">{c.now === null ? "removed" : short(c.now)}</span></>}
              </li>
            ))}
          </ul>
        </Confirm>
      )}
      {asking?.what === "delete" && (
        <Confirm title={production ? "Delete from production?" : "Delete this key?"} action="Delete key" onCancel={() => setAsking(null)} onConfirm={() => void act("Couldn’t delete", () => api.remove(server.id, name)).then((ok) => ok && (setDraft(() => ({})), onGone(), say({ kind: "done", text: "Key deleted, copy kept in History" })))}>
          <p className="font-normal"><span className="font-medium break-all text-fg">{name}</span> goes for every client. A full copy stays in History, so you can restore it.</p>
        </Confirm>
      )}
      {asking?.what === "restore" && (
        <Confirm title={production ? "Restore in production?" : "Restore this version?"} action="Restore version" onCancel={() => setAsking(null)} onConfirm={() => void act("Couldn’t restore", () => api.restore(server.id, name, asking.version.id)).then((ok) => ok && (onGone(), say({ kind: "done", text: "Version restored" })))}>
          <p className="font-normal">The whole key goes back to how it was at {when(asking.version.at)}. What’s there now is saved in History first.</p>
        </Confirm>
      )}
      {asking?.what === "clear" && (
        <Confirm title="Clear this key’s history?" action="Clear history" onCancel={() => setAsking(null)} onConfirm={() => void act("Couldn’t clear history", () => api.clearHistory(server.id, name))}>
          <p className="font-normal">This removes the saved versions from this computer. The key in Redis stays as it is.</p>
        </Confirm>
      )}
      {asking?.what === "unlock" && (
        <Confirm title="Allow edits on production?" action="Allow edits" onCancel={() => setAsking(null)} onConfirm={() => (setAsking(null), onReadOnly(false))}>
          <p className="font-normal">You’ll see what each write changes and confirm it. Production is read only again the next time you open it.</p>
        </Confirm>
      )}
      {asking?.what === "expiry" && live && <Expiry production={production} ttl={live.ttl} onCancel={() => setAsking(null)} onSet={(s) => void act("Couldn’t change expiry", () => api.setExpiry(server.id, name, s)).then((ok) => ok && say({ kind: "done", text: s === null ? "Expiry removed" : `Expires in ${span(s * 1000)}` }))} />}
    </div>
  );
}

function Expiry({ production, ttl, onSet, onCancel }: { production: boolean; ttl: number | null; onSet: (seconds: number | null) => void; onCancel: () => void }) {
  const [text, setText] = useState(ttl === null ? "" : span(ttl));
  const seconds = parseSpan(text);
  const empty = !text.trim();
  return (
    <Confirm title={production ? "Change expiry in production" : "Change expiry"} action={empty ? "Keep forever" : "Set expiry"} disabled={!empty && seconds === null} onCancel={onCancel} onConfirm={() => onSet(empty ? null : seconds)}>
      <label className="flex flex-col gap-2 font-normal">
        Time left, such as 30m, 12h or 7d. Leave it empty to keep the key forever.
        <input value={text} onChange={(e) => setText(e.target.value)} className={`${FIELD} h-8 font-medium`} />
      </label>
    </Confirm>
  );
}

const HEADS: Record<string, [string, string]> = { hash: ["Field", "Value"], zset: ["Member", "Score"], list: ["Index", "Item"], json: ["Path", "Value"], set: ["Member", ""] };

function RowsTable({ view, before, draft, canEdit, onChange }: { view: KeyView; before: KeyView | null; draft: Draft; canEdit: boolean; onChange: (id: string, value: string | null | undefined) => void }) {
  const { notes, removed } = useMemo(() => compare(view, before), [view, before]);
  const [a, b] = HEADS[view.kind] ?? ["Row", "Value"];
  const there = useMemo(() => new Set(view.rows.map((r) => r.id)), [view]);
  const added = Object.entries(draft).filter(([id, v]) => v !== null && !there.has(id));
  const max = view.kind === "zset" ? Math.max(...view.rows.map((r) => Math.abs(Number(r.value)) || 0), 1) : 0;
  const canAdd = canEdit && ["hash", "set", "zset"].includes(view.kind);
  return (
    <>
      <div className="shrink-0 overflow-x-auto rounded-lg border border-line bg-toolbar">
        <table className="w-full min-w-[560px] table-fixed text-[11px]">
          <thead>
            <tr className="text-left text-[10px]">
              <th scope="col" className="w-[36%] border-b border-line px-2.5 py-1.5 font-medium">{a}</th>
              <th scope="col" className="border-b border-line px-2.5 py-1.5 font-medium">{b}</th>
              <th scope="col" className="w-[22%] border-b border-line px-2.5 py-1.5 font-medium">{before && "Since the version before"}</th>
              <th scope="col" className="w-11 border-b border-line"><span className="sr-only">Remove</span></th>
            </tr>
          </thead>
          <tbody>
            {view.rows.map((r) => (
              <ValueRow key={r.id} kind={view.kind} row={r} edited={draft[r.id]} note={notes.get(r.id)} share={max && (Math.abs(Number(r.value)) || 0) / max} canEdit={canEdit} onChange={onChange} />
            ))}
            {added.map(([id, v]) => (
              <ValueRow key={`+${id}`} kind={view.kind} row={{ id, value: "", locked: null }} edited={v} isNew share={0} canEdit={canEdit} onChange={onChange} />
            ))}
            {removed.filter((r) => draft[r.id] == null).map((r) => (
              <ValueRow key={`-${r.id}`} kind={view.kind} row={r} edited={undefined} note={{ kind: "removed" }} share={0} canEdit={false} onChange={onChange} />
            ))}
          </tbody>
        </table>
      </div>
      {view.truncated && <p>Showing {count(view.rows.length)} of {count(view.length)}</p>}
      {canAdd && <AddRow kind={view.kind} taken={(id) => there.has(id) ? draft[id] !== null : draft[id] !== undefined} onAdd={onChange} head={a} />}
    </>
  );
}

interface RowProps {
  kind: string;
  row: Row;
  /** The unsaved value: undefined for none, null to remove the row. */
  edited: string | null | undefined;
  note?: Note;
  isNew?: boolean;
  /** Length of a sorted set's bar, 0 to 1. */
  share: number;
  canEdit: boolean;
  onChange: (id: string, value: string | null | undefined) => void;
}

const ValueRow = memo(function ValueRow({ kind, row, edited, note, isNew, share, canEdit, onChange }: RowProps) {
  const value = edited ?? row.value;
  const removing = edited === null;
  const changed = isNew || (edited !== undefined && edited !== row.value);
  const bad = changed && !removing ? problem(kind, value) : null;
  const label = kind === "json" ? pathLabel(row.id) : row.id;
  const canRemove = canEdit && !row.locked && ["hash", "set", "zset"].includes(kind);
  const gone = removing || note?.kind === "removed";
  return (
    <tr className="group [&>td]:border-b [&>td]:border-line-subtle last:[&>td]:border-0">
      <td className={`px-2.5 py-1 font-mono break-all text-fg select-text ${gone ? "line-through" : ""}`}>{label}</td>
      <td className="px-2.5 py-1">
        {kind !== "set" && (
          <div className="flex items-center gap-3">
            {canEdit && !row.locked && !gone ? (
              <input aria-label={`Value of ${label}`} value={value} spellCheck={false} onChange={(e) => onChange(row.id, !isNew && e.target.value === row.value ? undefined : e.target.value)} className={`${FIELD} h-7 font-mono ${kind === "zset" ? "w-28 shrink-0" : "w-full"} ${changed ? "border-warning-text!" : ""}`} />
            ) : (
              <span className={`py-1 font-mono break-all whitespace-pre-wrap text-fg select-text ${gone ? "line-through" : ""} ${kind === "zset" ? "w-28 shrink-0" : ""}`}>{row.value}</span>
            )}
            {kind === "zset" && !gone && <span aria-hidden className="h-3 min-w-0 flex-1"><span className="block h-full rounded-[3px] bg-kind-zset" style={{ width: `${share * 100}%` }} /></span>}
          </div>
        )}
      </td>
      <td className={`truncate px-2.5 py-1 ${bad || removing || note?.kind === "removed" ? "text-danger-text" : changed ? "text-warning-text" : note?.kind === "added" ? "text-success-text" : ""}`}>
        {bad ?? (removing ? "Will be removed" : isNew ? "Not written yet" : changed ? `Not written yet, was ${short(row.value)}` : row.locked ?? (note?.kind === "added" ? "Added" : note?.kind === "removed" ? "Removed" : note ? (kind === "zset" ? change(row.value, note.was) : `Was ${short(note.was)}`) : ""))}
      </td>
      <td className="px-1.5">
        {canRemove && (
          <button aria-label={removing ? `Keep ${label}` : `Remove ${label}`} onClick={() => onChange(row.id, removing || isNew ? undefined : null)} className={`flex size-6 items-center justify-center rounded-md hover:bg-toolbar-hover ${removing ? "text-fg" : "opacity-0 group-hover:opacity-100 hover:text-danger-text focus-visible:opacity-100"}`}>
            {removing ? <Undo2 size={14} /> : <Trash2 size={14} />}
          </button>
        )}
      </td>
    </tr>
  );
});

function change(now: string, was: string) {
  const d = Number((Number(now) - Number(was)).toPrecision(12));
  return Number.isFinite(d) ? `${d > 0 ? "+" : ""}${d}` : `Was ${was}`;
}

function AddRow({ kind, head, taken, onAdd }: { kind: string; head: string; taken: (id: string) => boolean; onAdd: (id: string, value: string) => void }) {
  const [id, setId] = useState("");
  const [value, setValue] = useState("");
  const bad = id && taken(id) ? `${head} is already there` : kind === "zset" && value && problem(kind, value);
  const ready = id !== "" && !bad && (kind !== "zset" || value !== "");
  return (
    <form
      className="flex shrink-0 flex-wrap items-center gap-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (!ready) return;
        onAdd(id, value);
        setId("");
        setValue("");
      }}
    >
      <input aria-label={`New ${head.toLowerCase()}`} placeholder={`New ${head.toLowerCase()}`} value={id} spellCheck={false} onChange={(e) => setId(e.target.value)} className={`${FIELD} h-8 w-56 font-mono`} />
      {kind !== "set" && <input aria-label={kind === "zset" ? "Score" : "Value"} placeholder={kind === "zset" ? "Score" : "Value"} value={value} spellCheck={false} onChange={(e) => setValue(e.target.value)} className={`${FIELD} h-8 ${kind === "zset" ? "w-28" : "w-72"} font-mono`} />}
      <button className={BUTTON} disabled={!ready}><Plus size={16} /> Add</button>
      {bad && <span className="text-danger-text">{bad}</span>}
    </form>
  );
}

function TextValue({ row, draft, canEdit, onChange }: { row: Row; draft: string | null | undefined; canEdit: boolean; onChange: (id: string, value: string | undefined) => void }) {
  return (
    <>
      <textarea aria-label="Value" readOnly={!canEdit || !!row.locked} value={draft ?? row.value} spellCheck={false} onChange={(e) => onChange("", e.target.value === row.value ? undefined : e.target.value)} className={`${FIELD} min-h-40 flex-1 resize-none py-2 font-mono text-[11px] leading-[18px] ${draft != null ? "border-warning-text!" : ""}`} />
      {row.locked && <p>{row.locked}</p>}
    </>
  );
}

function StreamView({ view }: { view: KeyView }) {
  const { entries, groups } = view.stream!;
  return (
    <>
      {groups.length > 0 && (
        <div className="flex shrink-0 flex-col gap-3 rounded-lg border border-line bg-toolbar p-3">
          <h3 className="font-semibold text-fg">How far each consumer group has read</h3>
          {groups.map((g) => (
            <div key={g.name} className="flex items-center gap-3.5 text-[11px] tabular-nums">
              <span className="w-28 truncate font-mono text-fg">{g.name}</span>
              <span className="h-4 flex-1 overflow-hidden rounded-[5px] bg-content ring-1 ring-line ring-inset">
                {g.lag !== null && <span className="block h-full bg-kind-stream" style={{ width: `${view.length ? Math.max(0, 1 - g.lag / view.length) * 100 : 100}%` }} />}
              </span>
              <span className="w-56">{g.lag === null ? "Position not known" : g.lag === 0 ? "Up to date" : `${count(g.lag)} behind`}, {count(g.pending)} not confirmed</span>
            </div>
          ))}
        </div>
      )}
      <div className="shrink-0 overflow-x-auto rounded-lg border border-line bg-toolbar">
        <table className="w-full min-w-[560px] table-fixed text-[11px]">
          <thead>
            <tr className="text-left text-[10px]">
              <th scope="col" className="w-44 border-b border-line px-2.5 py-1.5 font-medium">Entry</th>
              <th scope="col" className="w-36 border-b border-line px-2.5 py-1.5 font-medium">Time</th>
              <th scope="col" className="border-b border-line px-2.5 py-1.5 font-medium">Fields</th>
            </tr>
          </thead>
          <tbody>
            {entries.map((e) => (
              <tr key={e.id} className="[&>td]:border-b [&>td]:border-line-subtle last:[&>td]:border-0">
                <td className="px-2.5 py-1.5 font-mono text-fg select-text">{e.id}</td>
                <td className="px-2.5 py-1.5 tabular-nums">{when(Number(e.id.split("-")[0]))}</td>
                <td className="px-2.5 py-1.5 font-mono break-all select-text">{e.fields.map(([k, v]) => <span key={k} className="mr-3">{k}=<span className="text-fg">{short(v)}</span></span>)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {view.length > entries.length && <p>Showing the newest {entries.length} of {count(view.length)}</p>}
    </>
  );
}

function History({ versions, watching, drifted, inMemory, gone, shown, onNow, onPick, onClear }: { versions: Version[]; watching: boolean; /** The key changed since the newest version, unrecorded. */ drifted: boolean; inMemory: boolean; gone: boolean; /** The version on screen, null for the unrecorded present. */ shown?: number | null; onNow: () => void; onPick: (v: Version) => void; onClear: () => void }) {
  const strip = useRef<HTMLDivElement>(null);
  const last = versions.at(-1)?.id;
  // The newest version is the one people look for.
  useEffect(() => void strip.current?.scrollTo({ left: strip.current.scrollWidth }), [last, drifted]);
  return (
    <section aria-label="History" className="shrink-0 border-t border-line bg-toolbar px-4 pt-3 pb-3.5">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <h3 className="text-sm font-semibold text-fg">History</h3>
        <span className="text-[10px]">{watching ? "Watching, checked every second" : `Kept while you watch the key, and before every write you make. ${inMemory ? "Gone when you close the app." : "Encrypted on this computer."}`}</span>
        {versions.length > 0 && <button className="ml-auto text-[11px] hover:text-fg" onClick={onClear}>Clear history</button>}
      </div>
      {versions.length > 0 && (
        <div ref={strip} className="mt-3 flex overflow-x-auto pb-1">
          {versions.map((v, i) => (
            <button key={v.id} aria-pressed={v.id === shown} onClick={() => onPick(v)} className="min-w-32 flex-1 pr-2 text-left">
              <span className="flex h-4 items-center gap-2">
                <span className={`size-3.5 shrink-0 rounded-full border-2 ${v.id === shown ? "border-accent bg-accent" : "border-line-strong"}`} />
                {(drifted || i < versions.length - 1) && <span className="h-0.5 flex-1 bg-line" />}
              </span>
              <span className="mt-1.5 block font-semibold text-fg tabular-nums">{when(v.at)}</span>
              <span className="block truncate text-[10px]">{v.by}</span>
              <span className="block text-[10px]">{v.gone ? "Key gone" : i === 0 && !v.changes ? "Starting point" : `${count(v.changes)} ${v.changes === 1 ? "change" : "changes"}`}</span>
            </button>
          ))}
          {drifted && (
            <button aria-pressed={shown === null} onClick={onNow} className="min-w-32 flex-1 pr-2 text-left">
              <span className="flex h-4 items-center">
                <span className={`size-3.5 shrink-0 rounded-full border-2 ${shown === null ? "border-accent bg-accent" : "border-line-strong"}`} />
              </span>
              <span className="mt-1.5 block font-semibold text-fg">Now</span>
              <span className="block truncate text-[10px]">Changed elsewhere</span>
              <span className="block text-[10px]">{gone ? "Key gone, not saved" : "Not saved"}</span>
            </button>
          )}
        </div>
      )}
    </section>
  );
}

/** 14:05:12 today, 2026-12-24 14:05 on other days. */
function when(ms: number): string {
  if (!Number.isFinite(ms)) return "";
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (d.toDateString() === new Date().toDateString()) return `${time}:${pad(d.getSeconds())}`;
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${time}`;
}
