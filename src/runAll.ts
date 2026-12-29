// Runs statements one after the other, up to the first that goes wrong.
import type { Result, What } from "./Results";
import { outcomeText, plural, took } from "./sql";
import type { Event, Outcome, Row } from "./sqlApi";

/** Results kept of one run. A statement can return 32 MB, so their size counts too. */
const MOST = 50;
const MOST_CHARACTERS = 64e6;
const MOST_NOTICES = 200;

interface Wrong {
  /** Which of the list. */
  at: number;
  raw: unknown;
}

interface Wants {
  list: What[];
  /** What already ran of the same script. */
  before: Ran | null;
  /** These are batches of SQL Server, which can return several results each. */
  batches: boolean;
  run: (sql: string, on: (e: Event) => void) => Promise<Outcome>;
  /** Asked before each statement but the first. */
  goesOn: () => boolean;
  onDone: (what: What, o: Outcome) => void;
  /** All results so far. Also called for rows that arrive after their statement has ended. */
  onResults: (all: Result[]) => void;
}

export interface Ran {
  results: Result[];
  /** Statements that ended well, how long they took and the rows they changed. */
  done: number;
  elapsed: number;
  changed: number;
  status: string;
  notices: string[];
  wrong: Wrong | null;
}

const weight = (rows: Row[]) => rows.reduce((n, row) => row.reduce((m, v) => m + (v?.length ?? 0), n), 0);
const kindOf = (raw: unknown) => (typeof raw === "object" && raw && "kind" in raw ? raw.kind : "failed");

/** Stopped, by the user or by a limit. */
const isCut = (raw: unknown) => ["stopped", "timedOut", "tooBig"].includes(String(kindOf(raw)));

export async function runAll({ list, before, batches, run, goesOn, onDone, onResults }: Wants): Promise<Ran> {
  /** What each statement returned. A SQL Server batch can return several. */
  const got: Result[][] = list.map(() => []);
  const full = new Set<number>(); // statements whose last result has more rows
  const earlier = before?.results ?? [];
  const notices = [...(before?.notices ?? [])];
  const total = (before?.done ?? 0) + list.length;
  let [kept, size, left] = [earlier.length, 0, 0];
  for (const r of earlier) size += weight(r.rows);
  let [done, elapsed, changed] = [before?.done ?? 0, before?.elapsed ?? 0, before?.changed ?? 0];
  let last: Outcome | null = null;
  let wrong: Wrong | null = null;
  const all = () => earlier.concat(got.flatMap((g, k) => (full.has(k) ? g.map((r, i) => (i === g.length - 1 && !r.more ? (g[i] = { ...r, more: true }) : r)) : g)));

  for (const [k, what] of list.entries()) {
    if (k > 0 && !goesOn()) break;
    let keeping = false;
    const on = (e: Event) => {
      const mine = got[k];
      if (e.kind === "columns") {
        keeping = kept < MOST && size < MOST_CHARACTERS;
        if (!keeping) return void left++;
        kept++;
        mine.push({ sql: what.sql, columns: e.data, rows: [] });
      } else {
        if (!keeping) return;
        const r = mine.at(-1)!;
        mine[mine.length - 1] = { ...r, rows: r.rows.concat(e.data) };
        size += weight(e.data);
      }
      onResults(all());
    };
    try {
      last = await run(what.sql, on);
    } catch (raw) {
      wrong = { at: k, raw };
      // What came in before it was cut short stays, and what a batch returned
      // before it went wrong. Without any rows, "No rows" would be a guess.
      if (!(batches || isCut(raw)) || !got[k].at(-1)?.rows.length) got[k].pop();
      break;
    }
    done++;
    elapsed += last.elapsedMs;
    if (!last.hasColumns) changed += last.rows;
    if (last.truncated) full.add(k);
    notices.push(...last.notices, ...(last.cut ? ["Values over 64 KB were cut."] : []));
    onDone(what, last);
  }

  if (notices.length > MOST_NOTICES) notices.splice(MOST_NOTICES, Infinity, "There were more messages than these.");
  if (left) notices.push(`${left === 1 ? "1 more result isn’t" : `${left} more results aren’t`} shown.`);
  const results = all();
  let status: string;
  if (total === 1) status = wrong ? (isCut(wrong.raw) ? "Stopped" : "") : results.length > 1 ? `${results.length} results in ${took(elapsed)}` : outcomeText(list[0].sql, last!, last!.hasColumns);
  else if (done < total) status = `Stopped at ${done + 1} of ${total}`;
  else status = `${total} ${batches ? "batches" : "statements"} in ${took(elapsed)}${changed ? `, ${plural(changed)} changed` : ""}`;
  return { results, done, elapsed, changed, status, notices, wrong };
}
