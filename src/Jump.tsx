import { Search } from "lucide-react";
import { type KeyboardEvent, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { type Connection, keysApi, type KeyView, type Server } from "./api";
import { kindLabel } from "./colours";
import { span } from "./edits";
import { bytes, count } from "./format";
import { commandItems, type Item, keyItems, type Kind, known, preview, queryItems, savedItems, search, tableItems, type Target } from "./search";
import type { SavedQuery } from "./queries";
import { ACCENT_BUTTON, ROW, Segments } from "./parts";
import { sqlApi } from "./sqlApi";

const SHOWN = 100;
const KEY = "rounded-md border border-line px-1.5 py-0.5 text-[10px]";
const ACTIONS: Record<Kind, string> = { Table: "Open table", Key: "Open key", Query: "Open query", Command: "Run command" };

/** Keys and SQL, but not the names of saved queries. */
const isCode = (i: Item) => i.kind === "Key" || (i.target.to === "query" && !i.target.saved);

interface Props {
  connections: Connection[];
  queries: SavedQuery[];
  current: Connection | null;
  /** The open connection to `current`, when it's Redis. */
  server: Server | null;
  onGo: (target: Target) => void;
  onClose: () => void;
}

/** Finds tables, keys, queries and commands of every connection. */
export function Jump({ connections, queries, current, server, onGo, onClose }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState("");
  const slow = useDeferredValue(text);
  const [kind, setKind] = useState<Kind | "All">("All");
  const [at, setAt] = useState(0);
  const [keys, setKeys] = useState<Record<string, { items: Item[]; more: boolean }>>({});
  /** Connections still being read, and those that failed. */
  const [busy, setBusy] = useState<string[]>([]);
  const [failed, setFailed] = useState<Record<string, string>>({});
  const started = text.trim() !== "";
  const alive = useRef(true);

  useLayoutEffect(() => {
    alive.current = true;
    dialog.current!.showModal();
    const d = dialog.current!;
    return () => {
      alive.current = false;
      d.close();
    };
  }, []);

  const work = (name: string, job: Promise<void>) => {
    setBusy((b) => [...b, name]);
    job
      .catch((e) => alive.current && setFailed((f) => ({ ...f, [name]: String(e) })))
      .finally(() => alive.current && setBusy((b) => b.filter((_, i) => i !== b.indexOf(name))));
  };

  // Other servers are only reached once there's something to look for.
  useEffect(() => {
    if (!started) return;
    for (const c of connections) {
      if (c.engine === "redis" || known.has(c.url)) continue;
      work(c.name, sqlApi.open(c.url, true).then((s) => sqlApi.schema(s.id).then((schema) => void known.set(c.url, schema)).finally(() => void sqlApi.close(s.id))));
    }
  }, [started, connections]);

  const servers = useRef(new Map<string, Promise<Server>>());
  useEffect(() => () => {
    for (const s of servers.current.values()) s.then((x) => keysApi.disconnect(x.id), () => {});
    servers.current.clear();
  }, []);
  const reach = (c: Connection) => {
    if (server && c === current) return Promise.resolve(server);
    let s = servers.current.get(c.url);
    if (!s) servers.current.set(c.url, (s = keysApi.connect(c.url, true)));
    return s;
  };
  const newest = useRef(0);
  const wanted = text.trim();
  useEffect(() => {
    const mine = ++newest.current;
    setKeys({});
    if (wanted.length < 2) return;
    const t = setTimeout(() => {
      for (const c of connections) {
        if (c.engine !== "redis") continue;
        work(c.name, reach(c).then((s) => (mine === newest.current ? keysApi.find(s.id, wanted, null) : null)).then((f) => {
          if (f && mine === newest.current) setKeys((k) => ({ ...k, [c.url]: { items: keyItems(c, f), more: f.next !== null } }));
        }));
      }
    }, 250);
    return () => clearTimeout(t);
  }, [wanted, connections]);

  const fixed = useMemo(() => [...connections.flatMap((c) => (known.has(c.url) ? tableItems(c, known.get(c.url)!) : [])), ...savedItems(connections, queries), ...queryItems(connections, queries), ...commandItems(connections)], [connections, queries, busy]);
  const found = useMemo(() => {
    const all = search([...fixed, ...Object.values(keys).flatMap((k) => k.items)], slow, current?.url);
    return kind === "All" ? all : all.filter((i) => i.kind === kind);
  }, [fixed, keys, slow, kind, current]);
  const index = Math.min(at, Math.min(found.length, SHOWN) - 1);
  const picked = found[index] as Item | undefined;
  useEffect(() => void document.getElementById(`jump-${index}`)?.scrollIntoView({ block: "nearest" }), [index]);

  const [key, setKey] = useState<{ id: string; view: KeyView | null } | null>(null);
  useEffect(() => {
    if (picked?.target.to !== "key") return;
    const { connection, key } = picked.target;
    let live = true;
    // Not for every key the arrows pass.
    const t = setTimeout(() => void reach(connection).then((s) => keysApi.read(s.id, key)).then((view) => live && setKey({ id: picked.id, view }), () => {}), 150);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [picked?.id]);

  const more = useMemo((): { about: string; facts: [string, string][] } => {
    if (!picked) return { about: "", facts: [] };
    const t = picked.target;
    if (t.to === "table") {
      const schema = known.get(t.connection.url)!;
      return preview(schema, schema.tables.find((x) => x.id === t.table)!);
    }
    if (t.to === "key") {
      if (key?.id !== picked.id) return { about: "", facts: [] };
      const v = key.view;
      if (!v) return { about: "This key no longer exists.", facts: [] };
      return { about: "", facts: [["type", kindLabel(v.kind)], ["memory", v.bytes === null ? "not known" : bytes(v.bytes)], ["items", count(v.length)], ["expires", v.ttl === null ? "never" : `in ${span(v.ttl)}`]] };
    }
    return { about: picked.about ?? "", facts: picked.facts ?? [] };
  }, [picked, key]);

  const onKeyDown = (e: KeyboardEvent) => {
    const last = Math.min(found.length, SHOWN) - 1;
    const moves: Record<string, number> = { ArrowDown: index + 1, ArrowUp: index - 1, PageDown: index + 10, PageUp: index - 10 };
    if (e.key in moves) setAt(Math.max(0, Math.min(last, moves[e.key])));
    // Enter also picks a word while typing Vietnamese or Japanese.
    else if (e.key === "Enter" && !e.nativeEvent.isComposing && picked) onGo(picked.target);
    else return;
    e.preventDefault();
  };
  const names = [...new Set(busy)];
  const plus = (kind === "All" || kind === "Key") && Object.values(keys).some((k) => k.more) ? "+" : "";
  return (
    <dialog ref={dialog} aria-label="Jump to anything" onCancel={(e) => (e.preventDefault(), onClose())} onClick={(e) => e.target === dialog.current && onClose()} className="mx-auto mt-14 mb-auto w-[860px] max-w-[calc(100vw-32px)] overflow-hidden rounded-lg border border-line bg-elevated text-fg-secondary outline-none! backdrop:bg-scrim">
      <div className="flex items-center gap-3 border-b border-line px-3.5 py-3">
        <Search size={20} className="shrink-0" />
        <input
          autoFocus
          role="combobox"
          aria-expanded
          aria-controls="jump-list"
          aria-activedescendant={picked ? `jump-${index}` : undefined}
          aria-label="Search tables, keys, queries and commands"
          placeholder="Jump to a table, key, query or command"
          spellCheck={false}
          value={text}
          onChange={(e) => (setText(e.target.value), setAt(0))}
          onKeyDown={onKeyDown}
          className="h-8 min-w-0 flex-1 bg-transparent text-base text-fg outline-none! placeholder:text-fg-tertiary"
        />
        <kbd className={`${KEY} font-sans`}>Esc</kbd>
      </div>
      <div className="flex flex-wrap items-center gap-3 border-b border-line px-3.5 py-2.5">
        <Segments label="Show only" hideLabel value={kind} onPick={(k) => (setKind(k), setAt(0))} options={[["All", "All"], ["Table", "Tables"], ["Key", "Keys"], ["Query", "Queries"], ["Command", "Commands"]]} />
        <span role="status" className="ml-auto text-[11px] tabular-nums">
          {names.length ? `Looking in ${names.length > 2 ? `${names.length} connections` : names.join(" and ")}…` : started ? `${count(found.length)}${plus} ${found.length === 1 && !plus ? "match" : "matches"} across ${connections.length} ${connections.length === 1 ? "connection" : "connections"}` : ""}
        </span>
      </div>
      <div className="flex h-[min(480px,calc(100vh-240px))]">
        <div id="jump-list" role="listbox" aria-label="Matches" className="flex min-w-0 flex-[1.3] flex-col gap-0.5 overflow-auto p-2">
          {found.slice(0, SHOWN).map((i, n) => (
            <button key={i.id} id={`jump-${n}`} role="option" aria-selected={n === index} tabIndex={-1} onClick={() => setAt(n)} onDoubleClick={() => onGo(i.target)} className={`${ROW} h-10 ${n === index ? "bg-accent text-on-accent" : "hover:bg-toolbar-hover"}`}>
              <span className="min-w-0 flex-1">
                <span className={`block truncate text-xs ${n === index ? "" : "text-fg"} ${isCode(i) ? "font-mono" : ""}`}>{i.name}</span>
                <span className="block truncate text-[10px]">{i.detail}</span>
              </span>
              <span className="text-[10px]">{i.kind}</span>
            </button>
          ))}
          {found.length > SHOWN && <p className="px-2.5 py-2 text-[11px]">Type more to see the other {count(found.length - SHOWN)}{plus}.</p>}
          {!found.length && !names.length && <p className="m-auto text-center leading-[18px]">{kind === "Query" && !started ? <>Queries you save show up here, and those<br />you run, until you close the app.</> : <>Nothing matches.<br />Try part of a name, such as “ord”.</>}</p>}
          {Object.entries(failed).map(([name, why]) => <p key={name} className="px-2.5 py-1.5 text-[11px] break-words select-text"><span className="text-warning-text">Couldn’t look in {name}.</span> {why}</p>)}
        </div>
        {picked && (
          <div className="flex min-w-0 flex-1 flex-col gap-3 border-l border-line bg-toolbar p-4">
            <h2 className={`line-clamp-6 shrink-0 text-sm font-semibold break-words text-fg ${isCode(picked) ? "font-mono" : ""}`}>{picked.target.to === "query" && !picked.target.saved ? picked.target.sql : picked.name}</h2>
            {picked.target.to === "query" && picked.target.saved && <pre className="min-h-0 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg">{picked.target.sql}</pre>}
            {more.about && <p className="leading-[18px] font-normal">{more.about}</p>}
            {more.facts.length > 0 && (
              <dl className="min-h-0 overflow-auto rounded-lg border border-line bg-content">
                {more.facts.map(([k, v]) => (
                  <div key={k} className="flex justify-between gap-3 border-b border-line-subtle px-3 py-[7px] text-[11px] last:border-0">
                    <dt className="truncate">{k}</dt>
                    <dd className="truncate text-fg">{v}</dd>
                  </div>
                ))}
              </dl>
            )}
            <div className="mt-auto flex shrink-0 items-center justify-end gap-3">
              <kbd className={`${KEY} font-sans`}>↵</kbd>
              <button className={ACCENT_BUTTON} onClick={() => onGo(picked.target)}>{ACTIONS[picked.kind]}</button>
            </div>
          </div>
        )}
      </div>
    </dialog>
  );
}
