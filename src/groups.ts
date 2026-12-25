import type { KeyNode } from "./api";
import { LEGEND, type Mode } from "./colours";

/** One group of keys the map colours: a type, an expiry or a last use. */
export interface Group {
  mode: Mode;
  /** A place in `KeyNode[mode]`. */
  index: number;
}

export const groupLabel = (g: Group) => LEGEND[g.mode][g.index]?.label ?? "";

/** Fewer estimated keys than this, and a prefix has none of the group. */
const NONE = 0.5;

/** The tree with only the keys of `group`. Counts are the scan's estimates for
 *  the group. Its bytes are a share of the prefix's bytes, as the scan doesn't
 *  keep sizes per group. null when no key of the group is left. */
export function only(node: KeyNode, group: Group): KeyNode | null {
  const keys = node[group.mode][group.index] ?? 0;
  if (keys < NONE) return null;
  const share = node.keys > 0 ? keys / node.keys : 0;
  const scaled = (list: number[]) => list.map((n) => n * share);
  const kept = node[group.mode].map((n, i) => (i === group.index ? n : 0));
  return {
    ...node,
    keys,
    bytes: node.bytes * share,
    types: group.mode === "types" ? kept : scaled(node.types),
    ttl: group.mode === "ttl" ? kept : scaled(node.ttl),
    idle: group.mode === "idle" ? kept : scaled(node.idle),
    examples: node.picks?.[group.mode][group.index] ?? [],
    children: node.children.map((c) => only(c, group)).filter((c): c is KeyNode => c !== null),
  };
}

/** Whether any key of the scan is in the group, so filtering by it shows something. */
export const hasAny = (root: KeyNode, group: Group) => (root[group.mode][group.index] ?? 0) >= NONE;
