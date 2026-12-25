import type { KeyNode, Snapshot } from "./api";

// name, MB, thousands of keys, type index, ttl index, idle index, sub-prefixes
type Leaf = [string, number, number, number, number, number, string[]];
const SHOP: [string, Leaf[]][] = [
  ["cache", [["page", 1400, 1100, 0, 1, 0, ["category", "product", "home", "blog"]], ["search", 760, 640, 0, 2, 1, ["suggest", "results", "facets"]], ["image-meta", 440, 610, 1, 0, 3, ["thumb", "hero", "avatar"]]]],
  ["session", [["web", 980, 900, 1, 2, 0, ["eu", "us", "apac"]], ["mobile", 520, 410, 1, 3, 1, ["ios", "android"]]]],
  ["cart", [["active", 560, 180, 1, 2, 0, ["member", "guest"]], ["abandoned", 260, 96, 1, 0, 3, ["2026-11", "2026-10", "older"]]]],
  ["product", [["detail", 430, 84, 2, 0, 1, ["coffee", "gear", "gift"]], ["tags", 120, 22, 3, 0, 2, ["origin", "roast"]], ["stock", 90, 84, 0, 0, 0, ["hanoi", "berlin"]]]],
  ["orders", [["stream", 360, 0.001, 6, 0, 0, []], ["queue", 120, 0.002, 5, 0, 0, ["pack", "refund"]]]],
  ["leaderboard", [["weekly", 150, 0.052, 4, 3, 1, ["2026-w52", "2026-w51"]], ["alltime", 60, 0.001, 4, 0, 1, []]]],
  ["rate", [["ip", 110, 120, 0, 1, 0, ["login", "api"]], ["user", 40, 44, 0, 1, 0, ["api", "search"]]]],
];

const at = (n: number, i: number, keys: number) => Array.from({ length: n }, (_, j) => (i === j ? keys : 0));
const add = (a: number[], b: number[]) => a.map((x, i) => x + b[i]);
type Picks = NonNullable<KeyNode["picks"]>;
const noPicks = (): Picks => ({ types: at(8, -1, 0).map(() => []), ttl: at(4, -1, 0).map(() => []), idle: at(4, -1, 0).map(() => []) });
const both = (a: Picks, b: Picks): Picks => ({ types: a.types.map((l, i) => [...l, ...b.types[i]].slice(0, 3)), ttl: a.ttl.map((l, i) => [...l, ...b.ttl[i]].slice(0, 3)), idle: a.idle.map((l, i) => [...l, ...b.idle[i]].slice(0, 3)) });

function parent(name: string, children: KeyNode[]): KeyNode {
  return children.reduce<KeyNode>(
    (p, c) => ({ ...p, keys: p.keys + c.keys, bytes: p.bytes + c.bytes, types: add(p.types, c.types), ttl: add(p.ttl, c.ttl), idle: add(p.idle, c.idle), examples: [...p.examples, ...c.examples.slice(0, 2)].slice(0, 6), picks: both(p.picks!, c.picks ?? noPicks()) }),
    { name, keys: 0, bytes: 0, types: at(8, -1, 0), ttl: at(4, -1, 0), idle: at(4, -1, 0), examples: [], picks: noPicks(), children },
  );
}

export function mockRoot(): KeyNode {
  const groups = SHOP.map(([g, leaves]) =>
    parent(g, leaves.map(([name, mb, k, type, ttl, idle, subs]) => {
      const weights = subs.map((_, i) => 1 / (i + 1.5));
      const sum = weights.reduce((a, b) => a + b, 0);
      const leaf = (n: string, f: number, path: string): KeyNode => {
        const keys = Math.max(1, Math.round(k * 1000 * f));
        const examples = keys === 1 ? [path] : ["a91f07c2", "7c02e41d"].map((id) => `${path}:${id}`);
        const picks = noPicks();
        [picks.types[type], picks.ttl[ttl], picks.idle[idle]] = [examples, examples, examples];
        return { name: n, keys, bytes: mb * 1e6 * f, types: at(8, type, keys), ttl: at(4, ttl, keys), idle: at(4, idle, keys), examples, picks, children: [] };
      };
      return subs.length ? parent(name, subs.map((s, i) => leaf(s, weights[i] / sum, `${g}:${name}:${s}`))) : leaf(name, 1, `${g}:${name}`);
    })),
  );
  return parent("", groups.sort((a, b) => b.bytes - a.bytes));
}

/** Plays a scan in eight steps, so progress and re-layout can be worked on too. */
export function mockScan(onSnapshot: (s: Snapshot) => void): () => void {
  const root = mockRoot();
  let step = 0;
  const timer = setInterval(() => {
    step++;
    onSnapshot({ server: "Redis", version: "8.2 (mock)", usedMemory: 7.1e9, sizes: "measured", totalKeys: root.keys, scanned: Math.round((root.keys * step) / 8), elapsedMs: step * 300, done: step === 8, missing: [], root });
    if (step === 8) clearInterval(timer);
  }, 300);
  return () => clearInterval(timer);
}
