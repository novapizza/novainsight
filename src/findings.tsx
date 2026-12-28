import { CircleAlert, Copy, RefreshCw } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type { Job, Progress, Words } from "./checkup";
import { BUTTON, ICON_BUTTON, type Message } from "./parts";

// What Doctor shows of a checkup and its findings, whatever database they're from.

export interface Busy {
  /** What's running now, in words. */
  text: string;
  progress: Progress | null;
}

/** One job at a time: a new one stops the one before, and leaving stops it too. */
export function useJob() {
  const [busy, setBusy] = useState<Busy | null>(null);
  const job = useRef<Job<unknown> | null>(null);
  /** `over` says whether this job is still the one that counts, and ends it. */
  const run = useCallback(<T,>(text: string, start: (tell: (p: Progress) => void) => Job<T>) => {
    job.current?.stop();
    const mine = start((progress) => job.current === mine && setBusy({ text, progress }));
    job.current = mine;
    setBusy({ text, progress: null });
    const over = () => {
      if (job.current !== mine) return false;
      job.current = null;
      setBusy(null);
      return true;
    };
    return { result: mine.result, over };
  }, []);
  const stop = useCallback(() => job.current?.stop(), []);
  useEffect(
    () => () => {
      job.current?.stop();
      job.current = null;
    },
    [],
  );
  return { busy, run, stop };
}

/** The bar on top: check again, how far it is, and when it was last done. */
export function CheckBar({ busy, checked, onCheck, onStop, children }: { busy: Busy | null; /** When and how, once there's a result. */ checked: string | null; onCheck: () => void; onStop: () => void; children?: ReactNode }) {
  const share = busy?.progress ? busy.progress.done / Math.max(1, busy.progress.total) : 0;
  return (
    <>
      <div className="flex shrink-0 flex-wrap items-center gap-3 border-b border-line bg-toolbar p-2.5">
        <button className={BUTTON} disabled={!!busy} onClick={onCheck}><RefreshCw size={16} /> Check again</button>
        {busy ? (
          <>
            <span role="status" className="tabular-nums">{busy.text}{busy.progress ? `, ${Math.round(share * 100)}%` : "…"}</span>
            <button className={BUTTON} onClick={onStop}>Stop</button>
          </>
        ) : (
          checked && <span>{checked}</span>
        )}
        {children}
      </div>
      <div className="h-0.5 shrink-0 bg-fg-tertiary" style={{ width: `${share * 100}%` }} />
    </>
  );
}

export function FindingRow({ words: w, picked, onPick }: { words: Words; picked: boolean; onPick: () => void }) {
  return (
    <button aria-pressed={picked} onClick={onPick} className={`flex min-h-13 w-full shrink-0 items-center gap-3 rounded-lg border bg-toolbar px-3 py-2 text-left hover:bg-toolbar-hover ${picked ? "border-accent" : "border-line"}`}>
      <CircleAlert size={16} className="shrink-0 text-warning-text" />
      <span className="min-w-0 flex-1">
        <span className="block text-[11px] font-semibold text-fg">{w.title}</span>
        <span className="block truncate font-mono text-[10px]">{w.target}</span>
      </span>
      <span className="shrink-0 text-[11px] tabular-nums">{w.cost}</span>
    </button>
  );
}

export function Missing({ lines }: { lines: string[] }) {
  if (!lines.length) return null;
  return (
    <div className="mt-3 flex flex-col gap-1 text-[11px]">
      <h3 className="font-semibold text-fg">What this check can’t tell</h3>
      {lines.map((m) => <p key={m} className="font-normal">{m}</p>)}
    </div>
  );
}

/** One finding in full. `children` come last: what can be done about it from here. */
export function FindingDetail({ words: w, commandsTitle = "Commands", copyLabel = "Copy commands", copied = "Commands copied", say, children }: { words: Words; commandsTitle?: string; copyLabel?: string; copied?: string; say: (m: Message) => void; children?: ReactNode }) {
  const copy = () => navigator.clipboard.writeText(w.commands).then(() => say({ kind: "done", text: copied }), (e) => say({ kind: "error", text: "Couldn’t copy", reason: String(e) }));
  return (
    <section aria-label="Finding" className="flex min-w-0 flex-[1.2] flex-col gap-4 overflow-auto border-l border-line bg-toolbar p-5">
      <div>
        <h2 className="text-sm font-semibold text-fg">{w.title}</h2>
        <p className="mt-0.5 font-mono text-[11px] break-all select-text">{w.target}</p>
        <p className="mt-2 max-w-[64ch] font-normal leading-[18px]">{w.why}</p>
      </div>
      {w.bars && (
        <div>
          <h3 className="font-semibold text-fg">{w.bars.title}</h3>
          <div className="mt-2.5 flex flex-col gap-2 text-[11px] tabular-nums">
            {w.bars.rows.map((b, i) => (
              <div key={`${i} ${b.label}`} className="flex items-center gap-3">
                <span className="w-36 shrink-0 truncate">{b.label}</span>
                <span className="min-w-0 flex-1"><span className={`block h-[18px] min-w-0.5 rounded ${b.share === 1 ? "bg-scale-4" : "bg-scale-3"}`} style={{ width: `${b.share * 100}%` }} /></span>
                <span className="w-16 shrink-0 text-right text-fg">{b.value}</span>
              </div>
            ))}
          </div>
        </div>
      )}
      {w.advice && <div><h3 className="font-semibold text-fg">What to do</h3><p className="mt-1.5 max-w-[64ch] font-normal leading-[18px]">{w.advice}</p></div>}
      {w.commands && (
        <div>
          <div className="flex items-center justify-between"><h3 className="font-semibold text-fg">{commandsTitle}</h3><button className={ICON_BUTTON} aria-label={copyLabel} onClick={() => void copy()}><Copy size={16} /></button></div>
          <pre className="mt-2 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] text-fg select-text">{w.commands}</pre>
        </div>
      )}
      {children}
    </section>
  );
}
