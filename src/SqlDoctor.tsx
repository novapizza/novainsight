import { SquarePen } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { Connection } from "./api";
import { CheckBar, FindingDetail, FindingRow, Missing, useJob } from "./findings";
import { bytes } from "./format";
import { BUTTON, type Message } from "./parts";
import { spare, type SqlCheckup, sqlDoctorApi as api, type SqlFinding, sqlWords } from "./sqlCheckup";

interface Props {
  connection: Connection;
  /** The database to check, when it's another than the address names. */
  database: string | null;
  /** Kept in the background, so a check goes on behind the Query screen. */
  hidden: boolean;
  /** Puts SQL in the editor. Running it is up to the user. */
  onQuery: (sql: string) => void;
  say: (m: Message) => void;
}

/** Doctor for a SQL database. It only reads, on a connection of its own, so
 *  there's nothing here to lock or to undo. */
export function SqlDoctor({ connection, database, hidden, onQuery, say }: Props) {
  const [checkup, setCheckup] = useState<SqlCheckup | null>(null);
  const [error, setError] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
  const { busy, run, stop } = useJob();
  // The same finding reads differently on each kind of server, and so does its SQL.
  const words = useCallback((f: SqlFinding) => sqlWords(f, connection.engine), [connection.engine]);
  const idOf = (f: SqlFinding) => JSON.stringify([f.kind, words(f).target]);

  const check = useCallback(async () => {
    setError("");
    const { result, over } = run("Checking", (tell) => api.checkUp(connection.url, database, tell));
    try {
      const c = await result;
      if (over() && c) setCheckup(c);
    } catch (e) {
      if (over()) setError(String(e));
    }
  }, [run, connection.url, database]);
  useEffect(() => void check(), [check]);

  const findings = checkup?.findings ?? [];
  const finding = findings.find((f) => idOf(f) === picked) ?? findings[0];
  const free = spare(findings);

  return (
    <main hidden={hidden} className={hidden ? "" : "flex min-w-0 flex-1 flex-col bg-content"}>
      <CheckBar busy={busy} checked={checkup && `Checked at ${new Date(checkup.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}, ${checkup.server} ${checkup.version}`} onCheck={() => void check()} onStop={stop} />
      {error && <p role="alert" className="m-4 max-w-lg shrink-0 rounded-lg border border-line bg-danger-subtle px-3 py-2 text-fg select-text">{error}</p>}
      {!checkup ? (
        <div className="flex flex-1 items-center justify-center p-6">{busy ? "Checking this database. Nothing is changed." : !error && "Press Check again to start"}</div>
      ) : (
        <div className="flex min-h-0 flex-1">
          <section aria-label="Findings" className="flex min-w-0 flex-1 flex-col gap-2 overflow-auto px-4 py-5">
            <h2 className="text-[21px] leading-7 font-extrabold text-fg">{free > 0 ? `${bytes(free)} in indexes that do no work` : findings.length ? `${findings.length} ${findings.length === 1 ? "thing" : "things"} to look at` : `${checkup.server} looks healthy`}</h2>
            <p className="mb-2">{findings.length ? `${findings.length} ${findings.length === 1 ? "finding" : "findings"}. This check only reads: what to change is yours to decide.` : "Nothing stood out in this check."}</p>
            {free > 0 && (
              <div className="mb-3 shrink-0">
                <div aria-hidden className="flex h-7 gap-0.5">
                  <span className="rounded-[5px] bg-scale-3" style={{ flex: Math.max(checkup.bytes - free, 0) }} />
                  <span className="min-w-1 rounded-[5px] bg-scale-alert" style={{ flex: free }} />
                </div>
                <div className="mt-1.5 flex justify-between text-[11px] tabular-nums"><span>The rest of the database: {bytes(Math.max(checkup.bytes - free, 0))}</span><span>Unused, doubled or broken indexes: {bytes(free)}</span></div>
              </div>
            )}
            {findings.map((f) => <FindingRow key={idOf(f)} words={words(f)} picked={f === finding} onPick={() => setPicked(idOf(f))} />)}
            <Missing lines={checkup.missing} />
          </section>
          {finding && (
            <FindingDetail key={idOf(finding)} words={words(finding)} commandsTitle={finding.kind === "slow" ? "The slowest queries" : "SQL"} copyLabel="Copy SQL" copied="SQL copied" say={say}>
              <button className={`${BUTTON} self-start`} onClick={() => onQuery(words(finding).commands)}><SquarePen size={16} /> Open in Query</button>
              <p className="max-w-[64ch] font-normal leading-[18px]">That puts it in the editor without running it.</p>
            </FindingDetail>
          )}
        </div>
      )}
    </main>
  );
}
