import { Channel, invoke } from "@tauri-apps/api/core";
import { type RedisServer, usesMock } from "./api";
import { bytes, count, percent } from "./format";

export type Finding =
  | { kind: "saveFailed" }
  | { kind: "memoryFull"; used: number; limit: number; policy: string }
  | { kind: "noLimit"; used: number }
  | { kind: "fragmented"; ratio: number; used: number }
  | { kind: "neverExpires"; path: string[]; passing: boolean; keys: number; bytes: number; never: number; stale: number; staleBytes: number; idle: number[] }
  | { kind: "bigKey"; key: string; type: string; bytes: number; length: number }
  | { kind: "slow"; commands: { command: string; argument: string | null; count: number; maxMs: number }[] }
  | { kind: "hot"; keys: { key: string; uses: number }[] };

export interface Checkup {
  at: number;
  keys: number;
  bytes: number;
  measuredAll: boolean;
  findings: Finding[];
  missing: string[];
  canFix: boolean;
  server: RedisServer;
}

export interface Fix {
  id: number;
  at: number;
  path: string[];
  staleOnly: boolean;
  from: number;
  spread: number;
  changed: number;
}

export interface Progress {
  done: number;
  total: number;
  changed: number;
}

/** Something that takes a while, and can be stopped. */
export interface Job<T> {
  result: Promise<T>;
  stop: () => void;
}

export type Tell = (p: Progress) => void;

interface DoctorApi {
  checkUp(id: number, tell: Tell): Job<Checkup | null>;
  fixes(id: number): Promise<Fix[]>;
  expire(id: number, path: string[], days: number, staleOnly: boolean, tell: Tell): Job<Fix>;
  undo(id: number, fix: number, tell: Tell): Job<number>;
}

let runs = Date.now();
export function start<T>(command: string, args: Record<string, unknown>, tell: Tell): Job<T> {
  const run = ++runs;
  const onProgress = new Channel<Progress>();
  onProgress.onmessage = tell;
  return { result: invoke<T>(command, { ...args, run, onProgress }), stop: () => void invoke("stop_job", { run }) };
}

const engine: DoctorApi = {
  checkUp: (id, tell) => start("check_up", { id }, tell),
  fixes: (id) => invoke("fixes", { id }),
  expire: (id, path, days, staleOnly, tell) => start("expire_under", { id, path, days, staleOnly }, tell),
  undo: (id, fix, tell) => start("undo_expire", { id, fix }, tell),
};

const DAY = 86_400_000;

function mock(): DoctorApi {
  let fixes: Fix[] = [];
  const play = <T,>(tell: Tell, total: number, done: () => T, stopped: () => T): Job<T> => {
    let stop = false;
    const result = (async () => {
      for (let i = 1; i <= 6; i++) {
        await new Promise((r) => setTimeout(r, 200));
        if (stop) return stopped();
        tell({ done: (total * i) / 6, total, changed: 0 });
      }
      return done();
    })();
    return { result, stop: () => void (stop = true) };
  };
  const all: Finding[] = [
    { kind: "noLimit", used: 7.1e9 },
    { kind: "neverExpires", path: ["cart", "abandoned"], passing: false, keys: 96_000, bytes: 260e6, never: 96_000, stale: 71_000, staleBytes: 192e6, idle: [900, 4100, 20_000, 71_000] },
    { kind: "neverExpires", path: ["cache", "image-meta"], passing: true, keys: 610_000, bytes: 440e6, never: 610_000, stale: 0, staleBytes: 0, idle: [55_000, 122_000, 433_000, 0] },
    { kind: "bigKey", key: "orders:stream", type: "stream", bytes: 360e6, length: 1_900_000 },
    { kind: "slow", commands: [{ command: "KEYS", argument: "session:*", count: 96, maxMs: 412 }, { command: "HGETALL", argument: "config:all", count: 4, maxMs: 28 }] },
    { kind: "hot", keys: [{ key: "product:stock:hanoi:2041", uses: 214 }, { key: "product:stock:hanoi:2077", uses: 120 }] },
  ];
  return {
    checkUp: (_, tell) => play<Checkup | null>(tell, 4.2e6, () => ({ at: Date.now(), keys: 4.2e6, bytes: 6.4e9, measuredAll: false, missing: ["This database is big, so keys were sampled. A single huge key can be missed."], server: "Redis", canFix: true, findings: all.filter((f) => f.kind !== "neverExpires" || !fixes.some((x) => x.path.join() === f.path.join())) }), () => null),
    fixes: async () => fixes,
    expire(_, path, days, staleOnly, tell) {
      const fix = () => {
        const f = { id: Date.now(), at: Date.now(), path, staleOnly, from: Date.now() + days * DAY, spread: (days * DAY) / 10, changed: 71_000 };
        fixes = [f, ...fixes];
        return f;
      };
      return play(tell, 4.2e6, fix, fix);
    },
    undo: (_, id, tell) => play(tell, 4.2e6, () => ((fixes = fixes.filter((f) => f.id !== id)), 71_000), () => 0),
  };
}

export const doctorApi = usesMock ? mock() : engine;

export interface Words {
  title: string;
  /** The key, prefix, table or statement it's about. */
  target: string;
  /** What it costs, at the end of the row. */
  cost: string;
  why: string;
  bars: { title: string; rows: { label: string; share: number; value: string }[] } | null;
  commands: string;
  /** What to do, when it can't be done from here. */
  advice: string;
}

const KINDS: Record<string, string> = { zset: "sorted set", json: "JSON document" };
const SLOW: Record<string, string> = {
  KEYS: "KEYS reads every key name in one go. Use SCAN in your code instead.",
  SMEMBERS: "Read big sets with SSCAN, a part at a time.",
  HGETALL: "Read only the fields you need with HMGET, or use HSCAN.",
  LRANGE: "Ask for a shorter range.",
  ZRANGE: "Ask for a shorter range.",
  DEL: "UNLINK does the same and frees the memory in the background.",
  FLUSHALL: "Add ASYNC to empty it in the background.",
  FLUSHDB: "Add ASYNC to empty it in the background.",
};
const SPLIT: Record<string, string> = {
  stream: "Trim it when you add to it: XADD with MAXLEN or MINID keeps only what your consumers still need. Entries you trim are gone, so check that every consumer group has read them.",
  string: "Store it outside Redis, or compress it.",
  json: "Split it into one key per part you read on its own.",
};

/** A value as redis-cli reads it. Key names can hold anything, line breaks too,
 *  and these commands are made to be pasted. */
export function quote(value: string): string {
  if (/^[\w:.,@/+*-]+$/.test(value)) return value;
  const hex = (c: string) => [...new TextEncoder().encode(c)].map((b) => `\\x${b.toString(16).padStart(2, "0")}`).join("");
  return `"${value.replace(/["\\]/g, "\\$&").replace(/[$`\p{C}\p{Zl}\p{Zp}]/gu, hex)}"`;
}
/** The same for a search, where these characters would match anything. */
const pattern = (path: string[]) => quote(`${path.join(":").replace(/[*?[\]\\]/g, "\\$&")}*`);
const call = (c: { command: string; argument: string | null }) => (c.argument === null ? c.command : `${c.command} ${quote(c.argument)}`);

export const pathText = (path: string[]) => `${path.join(":")}:*`;

/** What the fix for this finding does: expire all of its keys, or only unused ones. */
export const staleOnly = (f: Finding) => f.kind === "neverExpires" && !f.passing;
export const freeable = (findings: Finding[]) => findings.reduce((sum, f) => sum + (f.kind === "neverExpires" ? f.staleBytes : 0), 0);

/** Bars as long as their numbers, the biggest filling the row. */
export function bars(title: string, rows: [string, number, string][]): NonNullable<Words["bars"]> {
  const max = Math.max(...rows.map((r) => r[1]), 1e-9);
  return { title, rows: rows.map(([label, n, value]) => ({ label, share: n / max, value })) };
}

export function words(f: Finding): Words {
  const none = { bars: null, commands: "", advice: "" };
  switch (f.kind) {
    case "saveFailed":
      return { ...none, title: "The last save to disk failed", target: "Background save", cost: "Data at risk", why: "Redis couldn’t write its data to disk. If it restarts now, everything since the last good save is lost.", commands: "INFO persistence\nBGSAVE", advice: "Check that the disk isn’t full and that Redis may write to its folder. The Redis log says why it failed. Then run BGSAVE." };
    case "memoryFull":
      return {
        ...none,
        title: "Memory is almost full",
        target: "maxmemory",
        cost: percent(f.used, f.limit),
        why: f.policy === "noeviction" ? "At the limit, this server refuses every write that needs memory." : `At the limit, this server deletes keys to make room (${f.policy}).`,
        bars: bars("Memory", [["Used", f.used, bytes(f.used)], ["Limit", f.limit, bytes(f.limit)]]),
        commands: "CONFIG GET maxmemory\nCONFIG SET maxmemory <bytes>",
        advice: "Free memory with the other findings here, or raise the limit if the machine has room.",
      };
    case "noLimit":
      return { ...none, title: "No memory limit is set", target: "maxmemory", cost: `${bytes(f.used)} used`, why: "Redis can grow until the machine runs out of memory. The system may then stop it without warning.", commands: "CONFIG SET maxmemory <bytes>\nCONFIG REWRITE", advice: "Set a limit below what the machine has, with room for saving. Hosted Redis often sets this for you. A test server doesn’t need one." };
    case "fragmented":
      return { ...none, title: "Memory is fragmented", target: "Fragmentation", cost: `${f.ratio.toFixed(1)} times`, why: `Redis holds ${f.ratio.toFixed(1)} times the memory its data needs. That happens after many keys were deleted or resized.`, commands: "CONFIG SET activedefrag yes", advice: "Redis can tidy up while it runs, at the cost of some processor time. Not every build supports it. A restart does the same." };
    case "neverExpires": {
      const share = percent(f.stale, f.keys);
      return {
        title: f.passing ? "Short-lived data never expires" : "Unused keys never expire",
        target: pathText(f.path),
        cost: f.staleBytes > 0 ? bytes(f.staleBytes) : `Holds ${bytes(f.bytes)}`,
        why: f.passing
          ? `${count(f.never)} keys here have no expiry, but their name says they’re made to be thrown away. ${f.stale > 0 ? `${share} haven’t been used for 30 days.` : "Without an expiry they only pile up."}`
          : `${count(f.never)} keys here have no expiry, and ${share} haven’t been used for 30 days.`,
        bars: f.idle.some((n) => n > 0) ? bars("Last time these keys were used", ["Within 1 hour", "Within 1 day", "Within 30 days", "Longer ago"].map((l, i) => [l, f.idle[i], count(f.idle[i])])) : null,
        commands: `SCAN 0 MATCH ${pattern(f.path)} COUNT 500\n${f.passing ? "" : "OBJECT IDLETIME <key>\n"}PEXPIREAT <key> <time> NX`,
        advice: "",
      };
    }
    case "bigKey":
      return { ...none, title: `One big ${KINDS[f.type] ?? f.type}`, target: f.key, cost: bytes(f.bytes), why: `${f.length > 0 && f.type !== "string" ? `It has ${count(f.length)} ${f.type === "stream" ? "entries" : "items"}. ` : ""}Redis serves nobody else while a command reads or deletes all of it.`, commands: f.type === "stream" ? `XINFO STREAM ${quote(f.key)}\nXADD ${quote(f.key)} MAXLEN ~ <entries> * …` : `MEMORY USAGE ${quote(f.key)}`, advice: SPLIT[f.type] ?? "Split it over several keys, for example by month or by the first letters of an id. Read it in parts until then." };
    case "slow": {
      const worst = f.commands[0];
      return {
        ...none,
        title: "Slow commands hold everyone up",
        target: call(worst),
        cost: `${count(worst.maxMs)} ms`,
        why: "Redis runs one command at a time, so every other client waits for these. They’re from the slow log of the last 24 hours, which keeps only the newest ones.",
        bars: bars("Slowest call of each", f.commands.map((c) => [`${c.command}, ${count(c.count)}×`, c.maxMs, `${count(c.maxMs)} ms`])),
        commands: f.commands.map(call).join("\n"),
        advice: f.commands.map((c) => SLOW[c.command]).filter(Boolean).join(" ") || "Find where your code runs these, and ask for less at once.",
      };
    }
    case "hot":
      return { ...none, title: f.keys.length === 1 ? "One key is used far more than others" : "A few keys are used far more than others", target: f.keys[0].key, cost: "Hot", why: "All use of a key lands on one server, so adding more servers doesn’t spread it.", bars: bars("Redis’s use counter, 0 to 255", f.keys.map((k) => [k.key, k.uses, String(k.uses)])), commands: "CLIENT TRACKING ON", advice: "Let your apps keep their own copy of these keys. Many Redis libraries call this client-side caching." };
  }
}
