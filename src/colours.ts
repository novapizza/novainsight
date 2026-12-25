import { type KeyNode, TYPES } from "./api";

export type Mode = "types" | "ttl" | "idle";

const TYPE_LABELS: Record<string, string> = { json: "JSON", zset: "sorted set" };
export const typeLabel = (i: number) => TYPE_LABELS[TYPES[i]] ?? TYPES[i];

/** What each entry of `node[mode]` means, and its colour role. */
export const LEGEND: Record<Mode, { label: string; role: string }[]> = {
  types: TYPES.map((t, i) => ({ label: typeLabel(i), role: `--color-kind-${t}` })),
  ttl: [
    { label: "Never expires", role: "--color-scale-alert" },
    { label: "Within 1 hour", role: "--color-scale-1" },
    { label: "Within 1 day", role: "--color-scale-2" },
    { label: "Later", role: "--color-scale-3" },
  ],
  idle: [
    { label: "Used within 1 hour", role: "--color-scale-4" },
    { label: "1 day", role: "--color-scale-3" },
    { label: "30 days", role: "--color-scale-2" },
    { label: "Longer ago", role: "--color-scale-1" },
  ],
};

/** The entry most of a prefix's keys fall in, or -1 when nothing is known. */
export function dominant(node: KeyNode, mode: Mode): number {
  const v = node[mode];
  const max = Math.max(...v);
  return max > 0 ? v.indexOf(max) : -1;
}

export const roleOf = (node: KeyNode, mode: Mode) => LEGEND[mode][dominant(node, mode)]?.role ?? "--color-kind-other";

/** A key's type as a place in `TYPES`. */
export const kindIndex = (kind: string) => {
  const i = (TYPES as readonly string[]).indexOf(kind);
  return i < 0 ? 7 : i;
};
export const kindLabel = (kind: string) => (kindIndex(kind) === 7 ? kind : typeLabel(kindIndex(kind)));
