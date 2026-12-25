import { useEffect, useState } from "react";
import type { Engine, Environment } from "./api";
import { connectionsApi as api, engineOf, type Safety, safetyText, type Saved } from "./connections";
import { checks, emptyFields, encrypts, type Fields, fromAddress, PORTS, toAddress } from "./fields";
import { BUTTON, Confirm, DANGER_BUTTON, FIELD, Segments } from "./parts";

const USERS: Record<Engine, string> = { redis: "default", postgres: "Required", sqlserver: "Your Windows account if empty" };
const DATABASES: Record<Engine, string> = { redis: "0", postgres: "Same as the user if empty", sqlserver: "The user’s default if empty" };

/** What the certificate file is for. SQL Server takes the server's own, the others an authority. */
const CERTIFICATES: Record<Engine, { label: string; hint: string }> = {
  redis: { label: "CA certificate", hint: "Only when your computer doesn’t trust the server’s authority. For Amazon ElastiCache, its CA bundle." },
  postgres: { label: "CA certificate", hint: "Only when your computer doesn’t trust the server’s authority. For Amazon RDS, the bundle of its region, such as ap-southeast-1-bundle.pem." },
  sqlserver: { label: "Server certificate", hint: "Accepts exactly the certificate in this file, for a server with one of its own." },
};

const RULES: Record<Environment, string> = {
  Local: "Writes happen as soon as you ask for them.",
  Staging: "Writes happen as soon as you ask for them.",
  Production: "Opens read only. You confirm each write after you allow edits.",
};

interface Props {
  /** The connection to edit, none for a new one. */
  old?: Saved;
  /** How many saved queries go with it. */
  queries: number;
  inMemory: boolean;
  onSaved: (saved: Saved) => void;
  onDeleted: () => void;
  onCancel: () => void;
}

export function ConnectionDialog({ old, queries, inMemory, onSaved, onDeleted, onCancel }: Props) {
  const parsed = old ? fromAddress(old.address) : null;
  /** Fields for a new connection, or one whose address they can hold. */
  const [way, setWay] = useState<"fields" | "address">(old && !parsed ? "address" : "fields");
  const [typed, setTyped] = useState(old?.address ?? "");
  const [fields, setFields] = useState<Fields>(parsed?.fields ?? emptyFields());
  const [stuck, setStuck] = useState(false);
  const address = way === "fields" ? toAddress(fields) : typed;
  const set = (change: Partial<Fields>) => setFields((f) => ({ ...f, ...change }));
  const pick = (next: "fields" | "address") => {
    setStuck(false);
    if (next === way) return;
    if (next === "address") {
      setTyped(address);
      setWay(next);
      return;
    }
    const taken = fromAddress(typed);
    if (!taken) return setStuck(true);
    setFields(taken.fields);
    if (taken.password) setPassword(taken.password);
    setWay(next);
  };
  const [name, setName] = useState(old?.name ?? "");
  /** null until the user touches the field. */
  const [password, setPassword] = useState<string | null>(null);
  const [env, setEnv] = useState<Environment | null>(old?.env ?? null);
  const [deleting, setDeleting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // It was about what's just been changed.
  useEffect(() => setError(""), [address, password]);
  const [judged, setJudged] = useState<{ address: string; safety: Safety | null } | null>(null);
  useEffect(() => {
    let current = true;
    void api.safety(address).then((safety) => current && setJudged({ address, safety }));
    return () => {
      current = false;
    };
  }, [address]);
  const safety = judged?.address === address ? judged.safety : null;
  const told = safety && safetyText(engineOf(address), safety, way === "fields");
  // Anything that isn't known to be this computer counts as production.
  const chosen = env ?? (safety?.local ? "Local" : "Production");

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
        <p className="font-normal"><span className="font-medium text-fg">{old.name}</span> and its password are removed from this computer. {engineOf(old.address) === "redis" ? "The data in Redis stays, and so does the history of its keys." : `The database stays as it is.${queries ? ` ${queries === 1 ? "The query you saved for it is" : `The ${queries} queries you saved for it are`} deleted too.` : ""}`}</p>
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
      <div className="flex flex-col items-start gap-1.5">
        <Segments label="Enter as" hideLabel value={way} onPick={pick} options={[["fields", "Host and user"], ["address", "Address"]]} />
        {stuck && <span className="text-[10px] font-normal text-warning-text">This address has settings the fields can’t show, so it stays as it is.</span>}
      </div>
      {way === "fields" ? (
        <>
          <Segments label="Server" value={fields.engine} onPick={(engine) => set({ engine, port: fields.port === PORTS[fields.engine] ? "" : fields.port })} options={[["redis", "Redis"], ["postgres", "PostgreSQL"], ["sqlserver", "SQL Server"]]} />
          <div className="flex gap-2">
            <label className="flex min-w-0 flex-1 flex-col gap-1.5">
              Host
              <input value={fields.host} onChange={(e) => set({ host: e.target.value })} placeholder="127.0.0.1 or db.example.com" spellCheck={false} autoComplete="off" className={`${FIELD} h-8 font-mono`} />
            </label>
            <label className="flex w-20 flex-col gap-1.5">
              Port
              <input value={fields.port} onChange={(e) => set({ port: e.target.value.replace(/\D/g, "") })} placeholder={PORTS[fields.engine]} inputMode="numeric" autoComplete="off" className={`${FIELD} h-8 font-mono`} />
            </label>
          </div>
          <div className="flex gap-2">
            <label className="flex min-w-0 flex-1 flex-col gap-1.5">
              User
              <input value={fields.user} onChange={(e) => set({ user: e.target.value })} placeholder={USERS[fields.engine]} spellCheck={false} autoComplete="off" className={`${FIELD} h-8 font-mono`} />
            </label>
            <label className="flex min-w-0 flex-1 flex-col gap-1.5">
              Database
              <input value={fields.database} onChange={(e) => set({ database: e.target.value })} placeholder={DATABASES[fields.engine]} spellCheck={false} autoComplete="off" className={`${FIELD} h-8 font-mono`} />
            </label>
          </div>
          <div className="flex flex-wrap gap-x-4 gap-y-1.5">
            {fields.engine === "redis" && (
              <label className="flex items-center gap-1.5">
                <input type="checkbox" checked={fields.tls} onChange={(e) => set({ tls: e.target.checked })} className="accent-accent" />
                Encrypted (TLS)
              </label>
            )}
            {encrypts(fields) && (
              <label className="flex items-center gap-1.5">
                <input type="checkbox" checked={fields.unchecked} onChange={(e) => set({ unchecked: e.target.checked })} className="accent-accent" />
                Don’t check the certificate
              </label>
            )}
          </div>
          {checks(fields) && (
            <div className="flex flex-col gap-1.5">
              <label htmlFor="certificate">{CERTIFICATES[fields.engine].label}</label>
              <div className="flex gap-2">
                <input id="certificate" value={fields.certificate} onChange={(e) => set({ certificate: e.target.value })} placeholder="None: what your computer trusts" spellCheck={false} autoComplete="off" className={`${FIELD} h-8 min-w-0 flex-1 font-mono`} />
                <button type="button" className={BUTTON} onClick={() => void api.pickCertificate().then((path) => path && set({ certificate: path }), (e) => setError(String(e)))}>
                  Choose…
                </button>
              </div>
              <span className="text-[10px] font-normal">{CERTIFICATES[fields.engine].hint}</span>
            </div>
          )}
          <span className="text-[10px] font-normal">
            {address && <span className="block font-mono break-all text-fg">{address}</span>}
            {told && <span className={told.weak ? "text-warning-text" : ""}>{told.text}</span>}
          </span>
        </>
      ) : (
        <label className="flex flex-col gap-1.5">
          Address
          <input value={typed} onChange={(e) => setTyped(e.target.value)} placeholder="redis://, postgres://, sqlserver:// or Server=…" spellCheck={false} autoComplete="off" className={`${FIELD} h-8 font-mono`} />
          <span className="text-[10px] font-normal">{told && <span className={told.weak ? "text-warning-text" : ""}>{told.text}</span>} A password in the address goes to your keychain too.</span>
        </label>
      )}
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
      {inMemory && <p className="font-normal text-warning-text">Your system’s keychain isn’t available, so this is only kept until you close the app.</p>}
      {problem}
    </Confirm>
  );
}
