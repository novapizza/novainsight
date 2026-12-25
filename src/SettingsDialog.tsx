import { useState } from "react";
import { Confirm, Segments } from "./parts";
import { type Settings, settingsApi } from "./settings";

const LIMITS: [string, string][] = [["10", "10 s"], ["30", "30 s"], ["60", "1 min"], ["300", "5 min"], ["1800", "30 min"], ["3600", "1 hour"]];

export function SettingsDialog({ now, onSaved, onCancel }: { now: Settings; onSaved: (s: Settings) => void; onCancel: () => void }) {
  const [limit, setLimit] = useState(String(now.queryLimit));
  const [error, setError] = useState("");
  return (
    <Confirm title="Settings" action="Save settings" onCancel={onCancel} onConfirm={() => void settingsApi.save({ queryLimit: Number(limit) }).then(onSaved, (e) => setError(String(e)))}>
      <div className="flex flex-col items-start gap-1.5">
        <h3 className="font-medium text-fg">Stop queries after</h3>
        <Segments label="Stop queries after" hideLabel value={limit} onPick={setLimit} options={LIMITS} />
        <p className="text-[10px] font-normal">For PostgreSQL and SQL Server. If the server doesn’t react within 10 seconds, the connection is closed.</p>
      </div>
      <div className="flex flex-col gap-1.5">
        <h3 className="font-medium text-fg">Memory</h3>
        <p className="text-[10px] font-normal">Results stop at 10,000 rows or 32 MB. A query that makes the app grow by 256 MB is stopped. These limits are fixed.</p>
      </div>
      {error && <p role="alert" className="rounded-lg border border-line bg-danger-subtle px-3 py-2 font-normal text-fg select-text">{error}</p>}
    </Confirm>
  );
}
