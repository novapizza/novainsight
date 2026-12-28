import { CircleCheck, Undo2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { Environment, Server } from "./api";
import { type Checkup, doctorApi as api, type Finding, type Fix, freeable, type Job, pathText, type Progress, staleOnly, words } from "./checkup";
import { CheckBar, FindingDetail, FindingRow, Missing, useJob } from "./findings";
import { bytes, count } from "./format";
import { ACCENT_BUTTON, BUTTON, Confirm, type Message, ReadOnly, Segments } from "./parts";

interface Props {
  server: Server;
  env: Environment;
  readOnly: boolean;
  onReadOnly: (on: boolean) => void;
  /** Kept in the background, so a check or fix goes on behind other screens. */
  hidden: boolean;
  onBrowse: (search: string, key: string | null) => void;
  say: (m: Message) => void;
}

type Asking = { what: "expire"; finding: Extract<Finding, { kind: "neverExpires" }>; days: Days } | { what: "undo"; fix: Fix } | null;
type Days = "1" | "7" | "30";
const idOf = (f: Finding) => JSON.stringify([f.kind, words(f).target]);
const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "long" });

export function Doctor({ server, env, readOnly, onReadOnly, hidden, onBrowse, say }: Props) {
  const [checkup, setCheckup] = useState<Checkup | null>(null);
  const [fixes, setFixes] = useState<Fix[]>([]);
  const [error, setError] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
  const [asking, setAsking] = useState<Asking>(null);
  const { busy, run, stop } = useJob();
  const [days, setDays] = useState<Days>("7");
  const production = env === "Production";

  const check = useCallback(async () => {
    setError("");
    const { result, over } = run("Checking", (tell) => api.checkUp(server.id, tell));
    try {
      const [c, f] = await Promise.all([result, api.fixes(server.id)]);
      if (!over()) return;
      if (c) setCheckup(c);
      setFixes(f);
    } catch (e) {
      if (over()) setError(String(e));
    }
  }, [run, server.id]);
  useEffect(() => void check(), [check]);

  const change = async <T,>(text: string, failed: string, start: (tell: (p: Progress) => void) => Job<T>, done: (r: T) => Message) => {
    setAsking(null);
    const { result, over } = run(text, start);
    try {
      say(done(await result));
    } catch (e) {
      say({ kind: "error", text: failed, reason: String(e), stays: true });
    }
    // What's left to fix, or to undo, is best asked of Redis itself.
    if (over()) void check();
  };
  const expire = (f: Extract<Finding, { kind: "neverExpires" }>, d: Days) =>
    change("Setting expiry", "Couldn’t finish setting expiry", (tell) => api.expire(server.id, f.path, Number(d), staleOnly(f), tell), (fix) => ({ kind: "done", text: `Expiry set on ${count(fix.changed)} keys` }));
  const undo = (fix: Fix) => change("Undoing", "Couldn’t undo", (tell) => api.undo(server.id, fix.id, tell), (n) => ({ kind: "done", text: `Expiry removed from ${count(n)} keys` }));

  const findings = checkup?.findings ?? [];
  const finding = findings.find((f) => idOf(f) === picked) ?? findings[0];
  const free = freeable(findings);

  return (
    <main hidden={hidden} className={hidden ? "" : "flex min-w-0 flex-1 flex-col bg-content"}>
      <CheckBar busy={busy} checked={checkup && `Checked at ${new Date(checkup.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}, ${checkup.measuredAll ? "every key" : "a sample of keys"}`} onCheck={() => void check()} onStop={stop}>
        {production && <div className="ml-auto"><ReadOnly on={readOnly} onChange={onReadOnly} /></div>}
      </CheckBar>
      {error && <p role="alert" className="m-4 max-w-lg shrink-0 rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{error}</p>}
      {!checkup ? (
        <div className="flex flex-1 items-center justify-center p-6">{busy ? "Checking this database. Nothing is changed." : !error && "Press Check again to start"}</div>
      ) : (
        <div className="flex min-h-0 flex-1">
          <section aria-label="Findings" className="flex min-w-0 flex-1 flex-col gap-2 overflow-auto px-4 py-5">
            <h2 className="text-[21px] leading-7 font-extrabold text-fg">{free > 0 ? `${bytes(free)} sits unused` : findings.length ? `${findings.length} ${findings.length === 1 ? "thing" : "things"} to look at` : `${checkup.server} looks healthy`}</h2>
            <p className="mb-2">{findings.length ? `${findings.length} ${findings.length === 1 ? "finding" : "findings"}. Nothing changes until you press a button.` : "Nothing stood out in this check."}</p>
            {free > 0 && (
              <div className="mb-3 shrink-0">
                <div aria-hidden className="flex h-7 gap-0.5">
                  <span className="rounded-[5px] bg-scale-3" style={{ flex: Math.max(checkup.bytes - free, 0) }} />
                  <span className="min-w-1 rounded-[5px] bg-scale-alert" style={{ flex: free }} />
                </div>
                <div className="mt-1.5 flex justify-between text-[11px] tabular-nums"><span>In use: {bytes(Math.max(checkup.bytes - free, 0))}</span><span>Unused for 30 days: {bytes(free)}</span></div>
              </div>
            )}
            {findings.map((f) => <FindingRow key={idOf(f)} words={words(f)} picked={f === finding} onPick={() => setPicked(idOf(f))} />)}
            {fixes.length > 0 && <h3 className="mt-3 font-semibold text-fg">Done, and can be undone</h3>}
            {fixes.map((f) => (
              <div key={f.id} className="flex min-h-13 shrink-0 items-center gap-3 rounded-lg border border-line bg-toolbar px-3 py-2">
                <CircleCheck size={16} className="shrink-0 text-success-text" />
                <span className="min-w-0 flex-1">
                  <span className="block text-[11px] font-semibold text-fg">{count(f.changed)} keys go from {day(f.from)}</span>
                  <span className="block truncate font-mono text-[10px]">{pathText(f.path)}</span>
                </span>
                <button className={BUTTON} disabled={readOnly || !!busy} onClick={() => setAsking({ what: "undo", fix: f })}><Undo2 size={16} /> Undo</button>
              </div>
            ))}
            <Missing lines={checkup.missing} />
          </section>
          {finding && <Detail key={idOf(finding)} {...{ finding, days, setDays, readOnly, onBrowse, say }} busy={!!busy} canFix={checkup.canFix} onFix={(f) => setAsking({ what: "expire", finding: f, days })} />}
        </div>
      )}

      {asking?.what === "expire" && (
        <Confirm title={production ? "Set expiry in production?" : "Set expiry on these keys?"} action={`Set ${asking.days} day expiry`} onCancel={() => setAsking(null)} onConfirm={() => void expire(asking.finding, asking.days)}>
          <p className="font-normal">
            {checkup?.server ?? "Redis"} will delete {staleOnly(asking.finding) ? <>the keys under <Name>{pathText(asking.finding.path)}</Name> that haven’t been used for 30 days</> : <>every key under <Name>{pathText(asking.finding.path)}</Name> that has no expiry, used or not</>}. They start to go {asking.days === "1" ? "in 1 day" : `in ${asking.days} days`}.
          </p>
          <p className="font-normal">Until then you can undo it here. Afterwards they’re gone: History doesn’t keep copies of them.</p>
        </Confirm>
      )}
      {asking?.what === "undo" && (
        <Confirm title={production ? "Undo in production?" : "Undo this expiry?"} action="Undo expiry" onCancel={() => setAsking(null)} onConfirm={() => void undo(asking.fix)}>
          <p className="font-normal">The keys under <Name>{pathText(asking.fix.path)}</Name> that still have this expiry won’t expire any more. An expiry your apps set since stays.</p>
        </Confirm>
      )}
    </main>
  );
}

const Name = ({ children }: { children: string }) => <span className="font-mono font-medium break-all text-fg">{children}</span>;

interface DetailProps {
  finding: Finding;
  days: Days;
  setDays: (d: Days) => void;
  readOnly: boolean;
  busy: boolean;
  canFix: boolean;
  onFix: (f: Extract<Finding, { kind: "neverExpires" }>) => void;
  onBrowse: Props["onBrowse"];
  say: Props["say"];
}

function Detail({ finding: f, days, setDays, readOnly, busy, canFix, onFix, onBrowse, say }: DetailProps) {
  return (
    <FindingDetail words={words(f)} commandsTitle={f.kind === "neverExpires" ? "What the fix runs" : f.kind === "slow" ? "The slowest calls" : "Commands"} say={say}>
      {f.kind === "neverExpires" && (
        <>
          <p className="max-w-[64ch] font-normal leading-[18px]">
            {staleOnly(f) ? "Only keys nobody has used for 30 days get an expiry. " : "Every key here without an expiry gets one. "}
            Do this only if your apps can do without them. It works in small batches, spreads the expiry out, and can be undone until the keys go.
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <Segments label="Expire in" value={days} onPick={setDays} options={[["1", "1 day"], ["7", "7 days"], ["30", "30 days"]]} />
            <button className={ACCENT_BUTTON} disabled={readOnly || busy || !canFix} onClick={() => onFix(f)}>Set {days} day expiry</button>
            <button className={BUTTON} onClick={() => onBrowse(`${f.path.join(":")}*`, null)}>Browse keys</button>
          </div>
          {!canFix ? <p>The fix needs Redis 7 or newer.</p> : readOnly && <p>This connection is read only. Press Read only above to allow edits.</p>}
        </>
      )}
      {f.kind === "bigKey" && <button className={`${BUTTON} self-start`} onClick={() => onBrowse(f.key, f.key)}>Open key</button>}
    </FindingDetail>
  );
}
