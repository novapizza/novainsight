import { useEffect, useState } from "react";
import type { Engine, Environment } from "./api";
import { connectionsApi as api, engineOf, guessEnv, type Saved } from "./connections";
import { Confirm, DANGER_BUTTON, FIELD, Segments } from "./parts";

const HINTS: Record<Engine, string> = {
  redis: "Use rediss:// for TLS.",
  postgres: "Encrypted and checked, unless it’s this computer. Add ?sslmode=require to skip the check.",
  sqlserver: "Encrypted and checked. Add ?trustServerCertificate=true to skip the check. Without a user, it signs in with Windows.",
};

const RULES: Record<Environment, string> = {
  Local: "Writes happen as soon as you ask for them.",
  Staging: "Writes happen as soon as you ask for them.",
  Production: "Opens read only. You confirm each write after you allow edits.",
};

interface Props {
  /** The connection to edit, none for a new one. */
  old?: Saved;
  onSaved: (saved: Saved) => void;
  onDeleted: () => void;
  onCancel: () => void;
}

export function ConnectionDialog({ old, onSaved, onDeleted, onCancel }: Props) {
  const [address, setAddress] = useState(old?.address ?? "");
  const [name, setName] = useState(old?.name ?? "");
  /** null until the user touches the field. */
  const [password, setPassword] = useState<string | null>(null);
  const [env, setEnv] = useState<Environment | null>(old?.env ?? null);
  const [deleting, setDeleting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // It was about what's just been changed.
  useEffect(() => setError(""), [address, password]);
  const chosen = env ?? guessEnv(address);

  const run = (work: Promise<void>) => {
    setBusy(true);
    setError("");
    work.catch((e) => {
      setError(String(e));
      setBusy(false);
    });
  };
  const problem = error && <p role="alert" className="rounded-lg border border-line bg-danger-subtle px-3 py-2 font-normal break-words text-fg select-text">{error}</p>;

  if (deleting && old)
    return (
      <Confirm key="delete" title="Delete this connection?" action="Delete connection" disabled={busy} onCancel={() => (setDeleting(false), setError(""))} onConfirm={() => run(api.remove(old.id).then(onDeleted))}>
        <p className="font-normal"><span className="font-medium text-fg">{old.name}</span> and its password are removed from this computer. {engineOf(old.address) === "redis" ? "The data in Redis stays, and so does the history of its keys." : "The database stays as it is."}</p>
        {problem}
      </Confirm>
    );
  return (
    <Confirm
      key="edit"
      title={old ? "Edit connection" : "Add a connection"}
      action={busy ? "Saving…" : old ? "Save connection" : "Save and connect"}
      disabled={busy || !address.trim()}
      extra={old && <button type="button" className={DANGER_BUTTON} onClick={() => (setDeleting(true), setError(""))}>Delete</button>}
      onCancel={onCancel}
      onConfirm={() => run(api.save({ id: old?.id ?? null, name: name.trim(), address: address.trim(), env: chosen, password }).then(onSaved))}
    >
      <label className="flex flex-col gap-1.5">
        Address
        <input value={address} onChange={(e) => setAddress(e.target.value)} placeholder="redis://, postgres://, sqlserver:// or Server=…" spellCheck={false} autoComplete="off" className={`${FIELD} h-8 font-mono`} />
        <span className="text-[10px] font-normal">{address.trim() && HINTS[engineOf(address)]} A password in the address goes to your keychain too.</span>
      </label>
      <label className="flex flex-col gap-1.5">
        Password
        <input type="password" value={password ?? ""} onChange={(e) => setPassword(e.target.value || null)} placeholder={old?.hasPassword && password === null ? "Saved in your keychain" : "None"} autoComplete="new-password" className={`${FIELD} h-8`} />
        {old?.hasPassword && (
          <span className="flex gap-2 text-[10px] font-normal">
            {password === "" ? "The saved password will be removed." : "Leave it empty to keep the saved one."}
            {password !== "" ? <button type="button" className="text-fg underline" onClick={() => setPassword("")}>Remove it</button> : <button type="button" className="text-fg underline" onClick={() => setPassword(null)}>Keep it</button>}
          </span>
        )}
      </label>
      <label className="flex flex-col gap-1.5">
        Name
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Host and database, if you leave it empty" className={`${FIELD} h-8`} />
      </label>
      <div className="flex flex-col items-start gap-1.5">
        <Segments label="Environment" value={chosen} onPick={setEnv} options={[["Local", "Local"], ["Staging", "Staging"], ["Production", "Production"]]} />
        <span className="text-[10px] font-normal">{RULES[chosen]}</span>
      </div>
      {problem}
    </Confirm>
  );
}
