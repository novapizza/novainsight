import { ChevronLeft, Moon, Pencil, Plus, RefreshCw, Search, Settings as Gear, Sun, TriangleAlert } from "lucide-react";
import { Fragment, type ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import { type Connection, keysApi, type KeyNode, localServers, scanMap, type Server, type Snapshot } from "./api";
import { dominant, LEGEND, type Mode, typeLabel } from "./colours";
import { asConnection, connectionsApi, ownConnection, type Saved } from "./connections";
import { ConnectionDialog } from "./ConnectionDialog";
import { Doctor } from "./Doctor";
import { prefixPattern } from "./edits";
import { bytes, count, percent } from "./format";
import { Jump } from "./Jump";
import type { Target } from "./search";
import { KeyMap, type Path, type Size } from "./KeyMap";
import { Keys } from "./Keys";
import { Logo } from "./Logo";
import { BUTTON, Confirm, ICON_BUTTON, type Message, ROW, Segments, Toast } from "./parts";
import { type Group, groupLabel, hasAny, only } from "./groups";
import { drafts, queriesApi, type SavedQuery } from "./queries";
import { Query, type Wish } from "./Query";
import { type Settings, settingsApi } from "./settings";
import { SettingsDialog } from "./SettingsDialog";
import { SqlDoctor } from "./SqlDoctor";
import { StatusMark, statusText, useStatus } from "./status";
import { firstDatabase } from "./branches";

const jumpKey = /mac/i.test(navigator.userAgent) ? "⌘K" : "Ctrl K";

const find = (root: KeyNode, path: Path) => path.reduce<KeyNode | undefined>((n, p) => n?.children.find((c) => c.name === p), root);

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex justify-between gap-3 border-b border-line-subtle px-3 py-2 text-[11px] last:border-0">
      <dt>{label}</dt>
      <dd className="truncate font-semibold text-fg">{children}</dd>
    </div>
  );
}

function Inspector({ node, path, total, sizes, group, onOpen, onBrowse, onKey }: { node: KeyNode; path: Path; total: number; sizes: Snapshot["sizes"]; group: Group | null; onOpen: (p: Path) => void; onBrowse: () => void; onKey: (key: string) => void }) {
  const never = node.keys > 0 ? node.ttl[0] / node.keys : 0;
  const type = dominant(node, "types");
  const mixed = node.types.filter((n) => n > node.keys * 0.01).length > 1;
  const idle = dominant(node, "idle");
  return (
    <aside className="flex w-[292px] shrink-0 flex-col gap-3.5 overflow-auto border-l border-line bg-toolbar p-3.5 tabular-nums">
      <div className="flex flex-col gap-1">
        <h2 className="font-mono text-sm break-all text-fg select-text">{path.join(":") || "All keys"}</h2>
        {type >= 0 && (
          <span className="flex items-center gap-1.5">
            <span className="size-2.5 rounded-[3px]" style={{ background: `var(${LEGEND.types[type].role})` }} />
            {mixed ? `mostly ${typeLabel(type)}` : typeLabel(type)}
          </span>
        )}
      </div>
      <dl className="shrink-0 rounded-lg border border-line">
        {sizes !== "none" && <Fact label={sizes === "estimated" ? "Memory, estimated" : "Memory"}>{bytes(node.bytes)}</Fact>}
        {sizes !== "none" && <Fact label="Share of all keys' memory">{percent(node.bytes, total)}</Fact>}
        <Fact label="Keys">{count(node.keys)}</Fact>
        {sizes !== "none" && <Fact label="Average size">{bytes(node.keys ? node.bytes / node.keys : 0)}</Fact>}
        <Fact label="Never expire">{percent(node.ttl[0], node.keys)}</Fact>
        <Fact label="Mostly used">{["within 1 hour", "within 1 day", "within 30 days", "longer ago"][idle] ?? "not known"}</Fact>
      </dl>
      {never > 0.95 && node.keys > 1000 && (
        <p className="flex gap-2 rounded-lg border border-line bg-warning-subtle px-3 py-2.5 text-fg">
          <TriangleAlert size={14} className="mt-px shrink-0 text-warning-text" />
          These keys never expire. They stay in memory until something deletes them.
        </p>
      )}
      <button className={`${BUTTON} self-start`} onClick={onBrowse}>{group ? `Browse keys, ${groupLabel(group).toLowerCase()}` : "Browse keys"}</button>
      {node.children.length > 0 && (
        <div className="flex flex-col">
          <h3 className="pb-1 font-semibold text-fg">Inside</h3>
          {node.children.slice(0, 12).map((c) => (
            <button key={c.name} onClick={() => onOpen([...path, c.name])} className={`${ROW} h-7 hover:bg-toolbar-hover`}>
              <span className="min-w-0 flex-1 truncate">{c.name || "(no prefix)"}</span>
              <span className="text-[10px]">{sizes === "none" ? `${count(c.keys)} keys` : bytes(c.bytes)}</span>
            </button>
          ))}
        </div>
      )}
      <div className="flex flex-col gap-1">
        <h3 className="pb-1 font-semibold text-fg">{group ? `Example keys, ${groupLabel(group).toLowerCase()}` : "Example keys"}</h3>
        {node.examples.map((k) => (
          <button key={k} onClick={() => onKey(k)} className={`${ROW} h-7 font-mono hover:bg-toolbar-hover`}><span className="truncate">{k}</span></button>
        ))}
      </div>
    </aside>
  );
}

export function App() {
  const [light, setLight] = useState(() => localStorage.getItem("theme") === "light");
  const [current, setCurrent] = useState<Connection | null>(localServers[0] ?? null);
  const [run, setRun] = useState(0);
  const [shot, setShot] = useState<Snapshot | null>(null);
  const [error, setError] = useState("");
  const [size, setSize] = useState<Size>("bytes");
  // Without sizes the map can only show key counts.
  const sizes = shot?.sizes ?? "measured";
  const shown: Size = sizes === "none" ? "keys" : size;
  const [mode, setMode] = useState<Mode>("types");
  /** The group the map is filtered to. It only counts while its colour mode is shown. */
  const [group, setGroup] = useState<Group | null>(null);
  const active = group?.mode === mode ? group : null;
  // A group's bytes are a share of its prefixes' bytes.
  const about = sizes === "estimated" || active ? "about " : "";
  /** What the Keys screen keeps, when it was opened from a filtered map. */
  const [keyFilter, setKeyFilter] = useState<Group | null>(null);
  const [zoom, setZoom] = useState<Path>([]);
  const [selected, setSelected] = useState<Path>([]);
  const [screen, setScreen] = useState<"map" | "keys" | "doctor">("map");
  /** The connection whose Doctor was opened. It stays, so its work goes on behind other screens. */
  const [examined, setExamined] = useState<number | null>(null);
  /** The same for a SQL connection, which has Query in place of the map and the keys. */
  const [sqlScreen, setSqlScreen] = useState<"query" | "doctor">("query");
  const [examinedSql, setExaminedSql] = useState<string | null>(null);
  /** Another database on the open connection's server than its address names. */
  const [database, setDatabase] = useState<string | null>(null);
  const [saved, setSaved] = useState<Connection[]>([]);
  /** From the developer's own file, in builds made for development. */
  const [own, setOwn] = useState<Connection[]>([]);
  const servers = useMemo(() => [...saved, ...own, ...localServers], [saved, own]);
  const { status, check } = useStatus(servers);
  const checking = servers.some((c) => (status[c.url]?.state ?? "checking") === "checking");
  /** The dialog: a connection to edit, or "new". */
  const [editing, setEditing] = useState<Saved | "new" | null>(null);
  const [inMemory, setInMemory] = useState(false);
  const [server, setServer] = useState<Server | null>(null);
  const [serverError, setServerError] = useState("");
  const [readOnly, setReadOnly] = useState(false);
  const [search, setSearch] = useState("");
  const [openKey, setOpenKey] = useState<string | null>(null);
  const [message, setMessage] = useState<Message | null>(null);
  /** Where the Query screen puts its tables. */
  const [sidebar, setSidebar] = useState<HTMLElement | null>(null);
  const [inTransaction, setInTransaction] = useState(false);
  /** Where the user wants to go while a transaction is open, and what to do there. */
  const [leaving, setLeaving] = useState<{ to: Connection; then?: () => void } | null>(null);
  const [jumping, setJumping] = useState(false);
  const [wish, setWish] = useState<Wish | null>(null);
  const [queries, setQueries] = useState<SavedQuery[]>([]);
  const [settings, setSettings] = useState<Settings | null>(null);
  const redis = current?.engine === "redis" ? current : null;
  const sql = current && current.engine !== "redis" ? current : null;
  const sqlDoctor = sql !== null && sqlScreen === "doctor";
  /** One Doctor for each time a connection is opened, like its Query screen. */
  const sqlKey = sql ? JSON.stringify([sql.url, database, run]) : null;
  const closeMessage = useCallback(() => setMessage(null), []);

  useEffect(() => {
    document.documentElement.classList.toggle("light", light);
    localStorage.setItem("theme", light ? "light" : "dark");
  }, [light]);

  useEffect(() => {
    connectionsApi.list().then((l) => setSaved(l.map(asConnection)), (e) => setMessage({ kind: "error", text: "Couldn’t read your connections", reason: String(e), stays: true }));
    connectionsApi.own().then((l) => setOwn(l.map(ownConnection)), (e) => setMessage({ kind: "error", text: "Couldn’t read your own connections", reason: String(e), stays: true }));
    connectionsApi.history().then((h) => {
      setInMemory(h.inMemory);
      if (h.note) setMessage({ kind: "error", text: "Your saved data needs attention", reason: h.note, stays: true });
    }, () => {});
  }, []);

  const readQueries = useCallback(() => void queriesApi.list().then(setQueries, (e) => setMessage({ kind: "error", text: "Couldn’t read your saved queries", reason: String(e), stays: true })), []);
  useEffect(readQueries, [readQueries]);
  useEffect(() => {
    drafts.onError = (reason) => setMessage({ kind: "error", text: "Couldn’t keep what you’re writing", reason });
    const flush = () => drafts.flush();
    window.addEventListener("pagehide", flush);
    window.addEventListener("blur", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      window.removeEventListener("blur", flush);
    };
  }, []);

  useEffect(() => {
    setShot(null);
    setError("");
    if (redis) return scanMap(redis.url, setShot, setError);
  }, [redis, run]);

  // The connection the Keys screen works through. Production starts read only.
  useEffect(() => {
    setServer(null);
    setServerError("");
    if (!redis) return;
    const locked = redis.env === "Production";
    setReadOnly(locked);
    let live = true;
    const opened = keysApi.connect(redis.url, locked);
    opened.then((s) => live && setServer(s), (e) => live && setServerError(String(e)));
    return () => {
      live = false;
      opened.then((s) => keysApi.disconnect(s.id), () => {});
    };
  }, [redis]);

  useEffect(() => {
    if (screen === "doctor" && server) setExamined(server.id);
  }, [screen, server]);
  useEffect(() => {
    if (sqlDoctor) setExaminedSql(sqlKey);
  }, [sqlDoctor, sqlKey]);

  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "k") return;
      // Before the editor, which has its own use for it.
      e.preventDefault();
      e.stopPropagation();
      if (!document.querySelector("dialog[open]")) setJumping(true);
    };
    window.addEventListener("keydown", on, true);
    return () => window.removeEventListener("keydown", on, true);
  }, []);

  const lock = (on: boolean) => {
    if (server) keysApi.setReadOnly(server.id, on).then(() => setReadOnly(on), (e) => setMessage({ kind: "error", text: "Couldn’t change that", reason: String(e) }));
  };
  const browse = (text: string, key: string | null, filter: Group | null = null) => {
    setKeyFilter(filter);
    setSearch(text);
    setOpenKey(key);
    setScreen("keys");
  };

  const open = (c: Connection, sure = false, then?: () => void) => {
    // Leaving closes the connection, and the transaction with it.
    if (inTransaction && !sure) return c === current ? then?.() : setLeaving({ to: c, then });
    if (c !== current) {
      setDatabase(null);
      setSearch("");
      setOpenKey(null);
      // An Undo left on screen would reach for the connection just closed.
      setMessage(null);
    }
    setZoom([]);
    setSelected([]);
    setGroup(null);
    setKeyFilter(null);
    setCurrent(c);
    setRun((n) => n + 1);
    then?.();
  };
  /** The same connection in another database. Like leaving, it closes what's open. */
  const pickDatabase = (name: string | null) => {
    if (!current || name === database) return;
    if (inTransaction) return setLeaving({ to: current, then: () => setDatabase(name) });
    setMessage(null);
    setDatabase(name);
  };
  /** Something for the Query screen to open, which then has to be the one in front. */
  const write = (wish: Omit<Wish, "n">) => {
    setSqlScreen("query");
    setWish({ n: Date.now(), ...wish });
  };
  const openSettings = () => settingsApi.get().then(setSettings, (e) => setMessage({ kind: "error", text: "Couldn’t read the settings", reason: String(e) }));
  const go = (t: Target) => {
    setJumping(false);
    if (!("connection" in t)) return t.to === "add" ? setEditing("new") : t.to === "settings" ? void openSettings() : setLight(!light);
    const then = () => {
      // The tables Jump knows are those of the database the address leads to.
      if (t.to === "table") setDatabase(null), write({ url: t.connection.url, table: t.table });
      else if (t.to === "query") write({ url: t.connection.url, ...(t.saved ? { saved: t.saved } : { sql: t.sql }) });
      else if (t.to === "key") browse(t.key, t.key);
      else if (t.to === "doctor" && t.connection.engine !== "redis") setSqlScreen("doctor");
      else if (t.to !== "connection") setScreen(t.to);
    };
    // What's open already stays as it is.
    if (t.connection !== current) open(t.connection, false, then);
    else if (t.to === "table" && database !== null && inTransaction) setLeaving({ to: t.connection, then });
    else then();
  };
  const onSaved = (s: Saved) => {
    const c = asConnection(s);
    const isNew = editing === "new";
    setSaved((l) => (isNew ? [...l, c] : l.map((o) => (o.saved?.id === s.id ? c : o))));
    setEditing(null);
    // The address or the password may be another now.
    check([c]);
    // The open connection reopens with what changed.
    if (isNew || current?.saved?.id === s.id) open(c);
    else setMessage({ kind: "done", text: "Connection saved" });
  };
  const onDeleted = (id: string) => {
    setSaved((l) => l.filter((o) => o.saved?.id !== id));
    setEditing(null);
    if (current?.saved?.id === id) setCurrent(null);
    drafts.forget(`saved:${id}`);
    readQueries();
    setMessage({ kind: "done", text: "Connection deleted" });
  };
  const zoomTo = useCallback((p: Path) => {
    setZoom(p);
    setSelected(p);
  }, []);

  // Only the keys of the picked group, when there is one.
  const view = useMemo(() => (shot && active ? only(shot.root, active) : (shot?.root ?? null)), [shot, active]);
  // A prefix can drop out of a later picture; fall back to one that's there.
  const zoomed = (view && find(view, zoom)) || view;
  const zoomPath = useMemo(() => (view && find(view, zoom) ? zoom : []), [view, zoom]);
  const picked = view && find(view, selected) ? selected : [];
  const node = view && find(view, picked);
  const legend = LEGEND[mode].map((l, index) => ({ ...l, index })).filter((l) => mode !== "types" || (shot?.root.types[l.index] ?? 0) > 0);

  return (
    <div className="flex h-full flex-col">
      <header className="flex h-[53px] shrink-0 items-center gap-2 border-b border-line bg-toolbar px-2.5">
        <Logo />
        <h1 className="mr-8 text-[21px] font-extrabold text-fg">NovaInsight</h1>
        <nav aria-label="Screens" className="mr-auto">
          {!sql && <Segments label="Screen" hideLabel value={screen} onPick={setScreen} options={[["map", "Map"], ["keys", "Keys"], ["doctor", "Doctor"]]} />}
          {sql && <Segments label="Screen" hideLabel value={sqlScreen} onPick={setSqlScreen} options={[["query", "Query"], ["doctor", "Doctor"]]} />}
        </nav>
        <button className={BUTTON} onClick={() => setJumping(true)}><Search size={16} /> Jump to a table, key or command <kbd className="rounded-md border border-line px-1.5 py-0.5 font-sans text-[10px]">{jumpKey}</kbd></button>
        <button className={ICON_BUTTON} aria-label="Settings" onClick={() => void openSettings()}><Gear size={16} /></button>
        <button className={ICON_BUTTON} aria-label={light ? "Switch to dark" : "Switch to light"} onClick={() => setLight(!light)}>
          {light ? <Sun size={16} /> : <Moon size={16} />}
        </button>
      </header>
      <div className="flex min-h-0 flex-1">
        <nav className="flex w-60 shrink-0 flex-col gap-1 overflow-auto border-r border-line bg-toolbar p-2.5">
          <div className="flex shrink-0 items-center pl-2.5">
            <h2 className="mr-auto py-1 font-semibold text-fg">Connections</h2>
            <button aria-label="Check connections again" title="Check connections again" disabled={checking} onClick={() => check(servers)} className="flex size-6 items-center justify-center rounded-md enabled:hover:text-fg disabled:text-fg-disabled">
              <RefreshCw size={14} className={checking ? "motion-safe:animate-spin" : ""} />
            </button>
          </div>
          {servers.map((c) => (
            <Fragment key={c.url}>
            <div title={statusText(status[c.url])} className="group relative shrink-0">
              <button aria-current={c === current} onClick={() => open(c)} className={`${ROW} h-10 ${c.saved ? "pr-9!" : ""} ${c === current ? "bg-accent text-on-accent" : "hover:bg-toolbar-hover"}`}>
              <StatusMark status={status[c.url]} selected={c === current} />
              <span className="min-w-0">
                <span className={`block truncate ${c === current ? "" : "text-fg"}`}>{c.name}</span>
                <span className="block truncate text-[10px]">{c.detail}</span>
                <span className="sr-only">{statusText(status[c.url])}</span>
              </span>
            </button>
              {c.saved && (
                <button aria-label={`Edit ${c.name}`} onClick={() => setEditing(c.saved!)} className={`absolute top-2 right-1.5 flex size-6 items-center justify-center rounded-md opacity-0 group-hover:opacity-100 focus-visible:opacity-100 ${c === current ? "text-on-accent hover:bg-accent-hover" : "hover:text-fg"}`}>
                  <Pencil size={14} />
                </button>
              )}
            </div>
            {/* What the open connection holds goes under it, a step in. */}
            {c === current && sql && <div ref={setSidebar} hidden={sqlDoctor} className={sqlDoctor ? "" : "ml-[13px] flex shrink-0 flex-col border-l border-line pl-1"} />}
            </Fragment>
          ))}
          <button className={`${BUTTON} mt-2`} onClick={() => setEditing("new")}><Plus size={16} /> Add connection</button>
          {!sql && screen === "map" && shot && <h2 className="px-2.5 pt-3.5 pb-1 font-semibold text-fg">Biggest prefixes</h2>}
          {!sql && screen === "map" && view?.children.slice(0, 20).map((g) => (
            <button key={g.name} onClick={() => zoomTo([g.name])} className={`${ROW} h-7 hover:bg-toolbar-hover`}>
              <span className="min-w-0 flex-1 truncate">{g.name || "(no prefix)"}</span>
              <span className="text-[10px] tabular-nums">{shown === "bytes" ? bytes(g.bytes) : count(g.keys)}</span>
            </button>
          ))}
        </nav>
        {sql && <Query key={sqlKey} connection={sql} database={database} onDatabase={pickDatabase} hidden={sqlDoctor} wish={wish?.url === sql.url ? wish : null} sidebar={sidebar} onTransaction={setInTransaction} queries={queries} onQueries={readQueries} inMemory={inMemory} say={setMessage} />}
        {sql && examinedSql === sqlKey && <SqlDoctor key={`doctor ${sqlKey}`} connection={sql} database={database} hidden={!sqlDoctor} onQuery={(text) => write({ url: sql.url, sql: text })} say={setMessage} />}
        {server && current && examined === server.id && <Doctor key={server.id} server={server} env={current.env} readOnly={readOnly} onReadOnly={lock} hidden={screen !== "doctor"} onBrowse={browse} say={setMessage} />}
        {!sql && (screen === "keys" || (screen === "doctor" && !server)) && (
          <main className="flex min-w-0 flex-1">
            {server && current ? (
              <Keys key={server.id} server={server} env={current.env} readOnly={readOnly} onReadOnly={lock} search={search} onSearch={setSearch} filter={keyFilter} onFilter={setKeyFilter} open={openKey} onOpen={setOpenKey} say={setMessage} inMemory={inMemory} />
            ) : (
              <div className="flex flex-1 items-center justify-center bg-content p-6">
                {serverError ? <p role="alert" className="max-w-lg rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{serverError}</p> : current ? "Connecting…" : `Pick or add a connection to ${screen === "keys" ? "see its keys" : "check it"}`}
              </div>
            )}
          </main>
        )}
        {!sql && screen === "map" && <main className="flex min-w-0 flex-1 flex-col bg-content">
          <div className="flex shrink-0 flex-wrap items-center gap-x-10 gap-y-2.5 border-b border-line bg-toolbar p-2.5">
            <Segments label="Size" value={shown} onPick={setSize} options={sizes === "none" ? [["keys", "Keys"]] : [["bytes", "Memory"], ["keys", "Keys"]]} />
            <Segments label="Colour" value={mode} onPick={setMode} options={[["types", "Type"], ["ttl", "Expiry"], ["idle", "Last used"]]} />
            <button className={`${BUTTON} ml-auto`} disabled={!current} onClick={() => setRun((n) => n + 1)}>
              <RefreshCw size={16} /> Scan again
            </button>
          </div>
          {shot && zoomed && zoomed.keys > 0 ? (
            <>
              <div className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-2 px-3.5 pt-2.5">
                <div className="mr-auto flex h-8 items-center gap-2">
                  {zoomPath.length > 0 && (
                    <button className={ICON_BUTTON} aria-label="Back" onClick={() => zoomTo(zoomPath.slice(0, -1))}>
                      <ChevronLeft size={16} />
                    </button>
                  )}
                  <h2 className="text-sm font-semibold text-fg">{zoomPath.length ? `${zoomPath.join(":")}, ${shown === "bytes" ? `${about}${bytes(zoomed.bytes)}` : `${count(zoomed.keys)} keys`}` : shown === "bytes" ? `Where ${about}${bytes(zoomed.bytes)} of memory goes` : `Where ${count(zoomed.keys)} keys are`}</h2>
                </div>
                {legend.map((l) => {
                  const g = { mode, index: l.index };
                  const on = active?.index === l.index;
                  return (
                    // Shows only the keys of this group; again to show all.
                    <button key={l.role} aria-pressed={on} disabled={!hasAny(shot.root, g)} title={on ? "Show all keys" : `Show only: ${l.label}`} onClick={() => setGroup(on ? null : g)} className={`flex h-6 items-center gap-1.5 rounded-md px-1.5 text-[11px] enabled:hover:bg-toolbar-hover disabled:opacity-40 ${on ? "bg-elevated text-fg ring-1 ring-line-strong" : active ? "opacity-50" : ""}`}>
                      <span className="size-2.5 rounded-[3px]" style={{ background: `var(${l.role})` }} />
                      {l.label}
                    </button>
                  );
                })}
                {active && <button className={`${BUTTON} h-6!`} onClick={() => setGroup(null)}>Show all</button>}
              </div>
              <div className="min-h-0 flex-1 p-2.5">
                <div className="relative h-full">
                  <KeyMap root={zoomed} rootPath={zoomPath} size={shown} mode={mode} selected={picked} light={light} onSelect={setSelected} onZoom={zoomTo} />
                </div>
              </div>
            </>
          ) : (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
              {error ? (
                <p role="alert" className="max-w-lg rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{error}</p>
              ) : !current ? (
                "Pick or add a connection to see its map"
              ) : shot && active ? (
                <>
                  No keys found for “{groupLabel(active)}”
                  <button className={BUTTON} onClick={() => setGroup(null)}>Show all</button>
                </>
              ) : shot ? (
                "This database has no keys"
              ) : (
                "Reading the first keys…"
              )}
            </div>
          )}
          {shot && (
            <footer className="shrink-0 border-t border-line bg-toolbar text-[10px] tabular-nums">
              <div className="h-0.5 bg-fg-tertiary" style={{ width: shot.done ? 0 : `${Math.min(100, (shot.scanned / Math.max(1, shot.totalKeys)) * 100)}%` }} />
              <div className="flex flex-wrap gap-x-6 gap-y-1 px-3.5 py-1.5">
                <span>{count(shot.totalKeys)} keys</span>
                <span>{shot.usedMemory === null ? `${shot.server} ${shot.version}, memory use not reported` : `${bytes(shot.usedMemory)} used by ${shot.server} ${shot.version}`}</span>
                {error && <span role="alert" className="text-danger-text">{error}</span>}
                {shot.missing.map((m) => <span key={m} className="text-warning-text">{m}</span>)}
                <span className="ml-auto">{shot.done ? `Scanned in ${(shot.elapsedMs / 1000).toFixed(1)}s${sizes === "none" ? "" : ", sizes estimated from a sample"}` : error ? "Scan stopped" : `Scanning, ${count(shot.scanned)} of ${count(shot.totalKeys)}`}</span>
              </div>
            </footer>
          )}
        </main>}
        {!sql && screen === "map" && shot && node && <Inspector node={node} path={picked} total={view?.bytes ?? 0} sizes={sizes} group={active} onOpen={setSelected} onBrowse={() => browse(prefixPattern(picked), null, active)} onKey={(k) => browse(prefixPattern(picked), k, active)} />}
      </div>
      <footer className="h-[15px] shrink-0 border-t border-line bg-elevated text-center text-[8px] leading-[14px] text-fg-faint">Go on, look inside</footer>
      {editing && <ConnectionDialog inMemory={inMemory} old={editing === "new" ? undefined : editing} queries={editing === "new" ? 0 : queries.filter((q) => q.connection === `saved:${editing.id}`).length} onSaved={onSaved} onDeleted={() => editing !== "new" && onDeleted(editing.id)} onCancel={() => setEditing(null)} />}
      {jumping && <Jump connections={servers} queries={queries} current={current} server={redis && server} onGo={go} onClose={() => setJumping(false)} />}
      {settings && <SettingsDialog now={settings} onSaved={() => (setSettings(null), setMessage({ kind: "done", text: "Settings saved" }))} onCancel={() => setSettings(null)} />}
      {leaving && (
        <Confirm title="Leave the open transaction?" action="Roll back and leave" onCancel={() => setLeaving(null)} onConfirm={() => (setLeaving(null), open(leaving.to, true, leaving.then))}>
          <p className="font-normal">Leaving <span className="font-medium text-fg">{leaving.to === current ? (database ?? firstDatabase.get(current.url) ?? current.name) : current?.name}</span> rolls back what this transaction changed. Commit it first to keep the changes.</p>
        </Confirm>
      )}
      {message && <Toast message={message} onClose={closeMessage} />}
    </div>
  );
}
