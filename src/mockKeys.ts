import { type Change, type KeysApi, type KeyView, type Row, TYPES, type Version } from "./api";

const rows = (o: Record<string, string>): Row[] => Object.entries(o).map(([id, value]) => ({ id, value, locked: null }));
const key = (key: string, kind: string, r: Record<string, string>, ttl: number | null = null): KeyView => ({ key, kind, ttl, bytes: 400, length: Object.keys(r).length, truncated: false, big: false, rows: rows(r), stream: null });

const SHOP: KeyView[] = [
  key("session:web:eu:a91f07c2", "hash", { cart_id: "c-7781", device: "desktop", last_seen: "14:05:12", locale: "vi-VN", user_id: "4821" }, 18_720_000),
  key("leaderboard:weekly:2026-w52", "zset", { "mai.tran": "9310", "jonas.w": "8910", "ines.d": "8025", "theo.l": "7244", "linnea.k": "6480" }, 777_600_000),
  key("product:detail:coffee:2041", "json", { '$["name"]': '"Da Lat honey process"', '$["price"]["amount"]': "18.5", '$["price"]["currency"]': '"USD"', '$["tags"][0]': '"single-origin"', '$["in_stock"]': "true" }),
  key("product:tags:origin:2041", "set", { "da-lat": "", washed: "", vietnam: "" }),
  key("orders:queue:pack", "list", { 0: "90412", 1: "90411", 2: "90405" }),
  key("product:stock:hanoi:2041", "string", { "": "118" }),
  {
    ...key("orders:stream", "stream", {}),
    length: 84_310,
    stream: {
      entries: [90412, 90411, 90409, 90405].map((o, i) => ({ id: `${1798120921884 - i * 47_000}-0`, fields: [["order", String(o)], ["total", "61.00"]] })),
      groups: [{ name: "emails", consumers: 2, pending: 0, lag: 0 }, { name: "packing", consumers: 1, pending: 2, lag: 12 }, { name: "analytics", consumers: 1, pending: 40, lag: 4310 }],
    },
  },
];

/** The engine's rules in miniature, in memory: read only, conflicts, history. */
export function mockKeys(): KeysApi {
  const keys = new Map(SHOP.map((k) => [k.key, k]));
  const readOnly = new Map<number, boolean>();
  const past = new Map<string, { info: Version; view: KeyView | null }[]>();
  const watched = new Map<string, ReturnType<typeof setInterval>>();
  const listeners = new Set<(server: string, key: string) => void>();
  let ids = 0;

  const record = (k: string, by: string, changes: number) => {
    const list = past.get(k) ?? [];
    const view = keys.get(k) ?? null;
    if (list.length && JSON.stringify(list.at(-1)!.view?.rows) === JSON.stringify(view?.rows)) return;
    past.set(k, [...list, { info: { id: ++ids, at: Date.now(), by: list.length ? by : "First seen", changes: list.length ? changes : 0, gone: !view, canRestore: !!view }, view }]);
  };
  const guard = (id: number) => {
    if (readOnly.get(id)) throw "This connection is read only. Allow edits first.";
  };
  const apply = (k: KeyView, changes: Change[]) => {
    const next = new Map(k.rows.map((r) => [r.id, r]));
    for (const c of changes) {
      if ((next.get(c.id)?.value ?? null) !== c.was) throw "Another client changed this key since you opened it. Nothing was written. Check the new value, then write again.";
      if (c.now === null) next.delete(c.id);
      else next.set(c.id, { id: c.id, value: c.now, locked: null });
    }
    const list = [...next.values()];
    if (k.kind === "zset") list.sort((a, b) => Number(b.value) - Number(a.value));
    keys.set(k.key, { ...k, rows: list, length: list.length });
  };
  const get = (k: string) => {
    const v = keys.get(k);
    if (!v) throw "This key no longer exists.";
    return v;
  };

  return {
    async connect(url, ro) {
      const id = ++ids;
      readOnly.set(id, ro);
      return { id, name: url };
    },
    async disconnect() {},
    async setReadOnly(id, on) {
      readOnly.set(id, on);
    },
    async find(_, text, _from, filter) {
      const pattern = new RegExp(text.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, "."), "i");
      // Made-up keys have a type to go by, nothing else.
      const kept = (k: KeyView) => filter?.mode !== "types" || TYPES.indexOf(k.kind as (typeof TYPES)[number]) === filter.index;
      return { keys: [...keys.values()].filter((k) => pattern.test(k.key) && kept(k)).map((k) => ({ key: k.key, kind: k.kind })), next: null };
    },
    async read(_, k) {
      return keys.get(k) ?? null;
    },
    async edit(id, k, changes) {
      guard(id);
      const v = get(k);
      record(k, "Another client", 1);
      apply(v, changes);
      record(k, "You", changes.length);
      return get(k);
    },
    async remove(id, k) {
      guard(id);
      const n = get(k).rows.length;
      record(k, "Another client", 1);
      keys.delete(k);
      record(k, "You, deleted", n);
    },
    async setExpiry(id, k, seconds) {
      guard(id);
      keys.set(k, { ...get(k), ttl: seconds === null ? null : seconds * 1000 });
      return get(k);
    },
    async history(_, k) {
      return { versions: (past.get(k) ?? []).map((p) => p.info), watching: watched.has(k) };
    },
    async version(_, k, v) {
      return past.get(k)?.find((p) => p.info.id === v)?.view ?? null;
    },
    async restore(id, k, v) {
      guard(id);
      const old = past.get(k)?.find((p) => p.info.id === v)?.view;
      if (!old) throw "There is no full copy of this version, so it can’t be restored.";
      keys.set(k, old);
      record(k, "You, restored", 1);
      return old;
    },
    async watch(_, k, on) {
      clearInterval(watched.get(k));
      watched.delete(k);
      if (!on) return;
      record(k, "First seen", 0);
      // Someone else works on the shop too: a watched leaderboard keeps moving.
      watched.set(k, setInterval(() => {
        const v = keys.get(k);
        if (v?.kind !== "zset") return;
        const r = v.rows[Math.floor(Math.random() * v.rows.length)];
        apply(v, [{ id: r.id, was: r.value, now: String(Number(r.value) + 135) }]);
        record(k, "Another client", 1);
        listeners.forEach((f) => ["mock:local", "mock:prod"].forEach((s) => f(s, k)));
      }, 4000));
    },
    async clearHistory(_, k) {
      past.delete(k);
    },
    onChange(f) {
      listeners.add(f);
      return () => listeners.delete(f);
    },
  };
}
