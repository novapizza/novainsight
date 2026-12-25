import type { Change, KeyView, Row } from "./api";

/** Unsaved edits of one key: row id to its new value, null to remove it. */
export type Draft = Record<string, string | null>;

const byId = (rows: Row[]) => new Map(rows.map((r) => [r.id, r.value]));

/** What the draft would change, against the value on screen. */
export function toChanges(rows: Row[], draft: Draft): Change[] {
  const now = byId(rows);
  return Object.entries(draft)
    .map(([id, value]) => ({ id, was: now.get(id) ?? null, now: value }))
    .filter((c) => c.was !== c.now);
}

export const invert = (changes: Change[]): Change[] => changes.map((c) => ({ id: c.id, was: c.now, now: c.was }));

export type Note = { kind: "added" } | { kind: "removed" } | { kind: "changed"; was: string };

/** How `view` differs from the version before it, per row. */
export function compare(view: KeyView, before: KeyView | null): { notes: Map<string, Note>; removed: Row[] } {
  const notes = new Map<string, Note>();
  if (!before || before.kind !== view.kind) return { notes, removed: [] };
  const old = byId(before.rows);
  const now = byId(view.rows);
  // With only part of a key in view, a row that isn't there may just be out of view.
  const whole = !view.truncated && !before.truncated;
  for (const r of view.rows) {
    const was = old.get(r.id);
    if (was === undefined) whole && notes.set(r.id, { kind: "added" });
    else if (was !== r.value) notes.set(r.id, { kind: "changed", was });
  }
  const removed = whole ? before.rows.filter((r) => !now.has(r.id)) : [];
  for (const r of removed) notes.set(r.id, { kind: "removed" });
  return { notes, removed };
}

/** Whether two readings hold the same data. Redis may list the same rows in another order. */
export function same(a: KeyView | null, b: KeyView | null): boolean {
  if (!a || !b) return a === b;
  // Two partial readings can show different parts of the same key.
  if (a.truncated || b.truncated) return a.kind === b.kind && a.length === b.length;
  const data = (v: KeyView) => JSON.stringify([v.kind, v.length, v.stream?.entries, v.rows.map((r) => [r.id, r.value]).sort(([x], [y]) => (x < y ? -1 : 1))]);
  return data(a) === data(b);
}

/** Why a value can't be written, if it can't. The engine checks again. */
export function problem(kind: string, value: string): string | null {
  if (kind === "zset") return value.trim() !== "" && !Number.isNaN(Number(value.replace(/^([+-]?)inf$/i, "$1Infinity"))) ? null : "A score must be a number";
  if (kind === "json") {
    try {
      JSON.parse(value);
    } catch {
      return "Not valid JSON. Text needs double quotes";
    }
  }
  return null;
}

/** `$["price"]["amount"]` as `price.amount`. */
export function pathLabel(path: string): string {
  const s = path.slice(1).replace(/\["([A-Za-z_][\w-]*)"\]/g, ".$1");
  return s.replace(/^\./, "") || "(whole document)";
}

const UNITS = { s: 1, m: 60, h: 3600, d: 86400 };

/** "90", "30m" or "1d 12h" in seconds; null when it isn't a length of time. */
export function parseSpan(text: string): number | null {
  const t = text.trim().toLowerCase();
  if (/^\d+$/.test(t)) return Number(t) || null;
  if (!/^(\d+\s*[smhd]\s*)+$/.test(t)) return null;
  return [...t.matchAll(/(\d+)\s*([smhd])/g)].reduce((sum, [, n, u]) => sum + Number(n) * UNITS[u as keyof typeof UNITS], 0) || null;
}

export function span(ms: number): string {
  const s = Math.max(1, Math.round(ms / 1000));
  const [d, h, m] = [Math.floor(s / 86400), Math.floor((s % 86400) / 3600), Math.floor((s % 3600) / 60)];
  const pad = (n: number) => String(n).padStart(2, "0");
  if (d) return h ? `${d}d ${pad(h)}h` : `${d}d`;
  if (h) return m ? `${h}h ${pad(m)}m` : `${h}h`;
  if (m) return s % 60 ? `${m}m ${pad(s % 60)}s` : `${m}m`;
  return `${s}s`;
}

/** The search that lists a map block's keys. Names like "(3 smaller)" aren't prefixes. */
export function prefixPattern(path: string[]): string {
  const end = path.findIndex((p) => p.startsWith("("));
  const parts = end < 0 ? path : path.slice(0, end);
  return parts.length ? `${parts.join(":")}*` : "";
}
