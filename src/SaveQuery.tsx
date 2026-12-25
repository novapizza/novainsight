import { useState } from "react";
import { Confirm, DANGER_BUTTON, FIELD } from "./parts";
import { queriesApi, sameName, type SavedQuery } from "./queries";

interface Props {
  connection: string;
  sql: string;
  /** The saved query this SQL came from. */
  from?: SavedQuery;
  /** Changes the name of `from`, or deletes it. */
  editing?: boolean;
  queries: SavedQuery[];
  /** They're gone when the app closes. */
  inMemory: boolean;
  onSaved: (q: SavedQuery, replaced: boolean) => void;
  onDelete: (q: SavedQuery) => void;
  onCancel: () => void;
}

export function SaveQuery({ connection, sql, from, editing, queries, inMemory, onSaved, onDelete, onCancel }: Props) {
  const [name, setName] = useState(from?.name ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const same = sameName(queries, connection, name);
  const taken = editing && same && same.id !== from!.id;
  const replaces = !editing && same;
  const save = () => {
    setBusy(true);
    queriesApi.save({ id: editing ? from!.id : (same?.id ?? null), connection, name: name.trim(), sql }).then((q) => onSaved(q, !!replaces), (e) => (setError(String(e)), setBusy(false)));
  };
  return (
    <Confirm title={editing ? "Edit saved query" : "Save query"} action={editing ? "Save name" : replaces ? "Replace query" : "Save query"} disabled={busy || !name.trim() || taken} extra={editing && <button type="button" className={DANGER_BUTTON} onClick={() => onDelete(from!)}>Delete</button>} onCancel={onCancel} onConfirm={save}>
      <label className="flex flex-col gap-1.5">
        Name
        <input value={name} onChange={(e) => (setName(e.target.value), setError(""))} onFocus={(e) => e.target.select()} maxLength={100} placeholder="Orders by city, last 30 days" spellCheck={false} autoComplete="off" className={`${FIELD} h-8`} />
        <span role="status" className="min-h-[15px] text-[10px] font-normal text-warning-text">{taken ? "Another saved query has this name." : replaces ? (same.sql === sql ? "This is saved already." : `This replaces the SQL saved as ${same.name}.`) : ""}</span>
      </label>
      <pre className="max-h-60 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg select-text">{sql}</pre>
      {inMemory && <p className="font-normal text-warning-text">Your system’s keychain isn’t available, so this is only kept until you close the app.</p>}
      {error && <p role="alert" className="rounded-lg border border-line bg-danger-subtle px-3 py-2 font-normal break-words text-fg select-text">{error}</p>}
    </Confirm>
  );
}
