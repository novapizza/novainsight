import { CircleAlert, CircleCheck, Lock, LockOpen, X } from "lucide-react";
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";

export const BUTTON = "h-8 px-2.5 inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border border-line bg-elevated text-xs font-medium text-fg-secondary enabled:hover:bg-elevated-hover enabled:hover:text-fg disabled:text-fg-disabled";
export const DANGER_BUTTON = `${BUTTON} enabled:hover:text-danger-text`;
export const ACCENT_BUTTON = "h-8 px-2.5 inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border text-xs font-medium enabled:border-accent enabled:bg-accent enabled:text-on-accent enabled:hover:bg-accent-hover disabled:border-line disabled:bg-elevated disabled:text-fg-disabled";
export const ICON_BUTTON = "w-8 h-8 inline-flex shrink-0 items-center justify-center rounded-lg border border-line bg-elevated text-fg-secondary enabled:hover:bg-elevated-hover enabled:hover:text-fg disabled:text-fg-disabled";
export const FIELD = "rounded-lg border border-line bg-elevated px-2.5 text-fg outline-none! placeholder:text-fg-tertiary focus:border-accent";
export const ROW = "flex w-full shrink-0 items-center gap-2 rounded-md px-2.5 text-left text-[11px]";

export function Segments<T extends string>({ label, hideLabel, value, options, onPick }: { label: string; hideLabel?: boolean; value: T; options: [T, string][]; onPick: (v: T) => void }) {
  return (
    <div className="flex items-center gap-2">
      {!hideLabel && <span>{label}</span>}
      <div role="group" aria-label={label} className="flex h-8 rounded-lg border border-line bg-elevated p-0.5">
        {options.map(([v, text]) => (
          <button key={v} type="button" aria-pressed={v === value} onClick={() => onPick(v)} className={`whitespace-nowrap rounded-md px-2 ${v === value ? "bg-accent text-on-accent" : "hover:text-fg"}`}>
            {text}
          </button>
        ))}
      </div>
    </div>
  );
}

/** A dialog with a Cancel button. Esc cancels, Enter in a field confirms. */
export function Confirm({ title, action, disabled, extra, onConfirm, onCancel, children }: { title: string; action: string; disabled?: boolean; /** A button apart from the others, on the left. */ extra?: ReactNode; onConfirm: () => void; onCancel: () => void; children: ReactNode }) {
  const dialog = useRef<HTMLDialogElement>(null);
  // Closed while it's still in the page, the browser gives focus back.
  useLayoutEffect(() => {
    const d = dialog.current!;
    d.showModal();
    (d.querySelector("input") ?? d).focus();
    return () => d.close();
  }, []);
  return (
    <dialog ref={dialog} tabIndex={-1} aria-label={title} onCancel={(e) => (e.preventDefault(), onCancel())} className="m-auto w-[440px] max-w-[calc(100vw-32px)] rounded-lg border border-line bg-elevated p-3 text-fg-secondary outline-none! backdrop:bg-scrim">
      <form className="flex flex-col gap-3" onSubmit={(e) => (e.preventDefault(), disabled || onConfirm())}>
        <h2 className="text-sm font-semibold text-fg">{title}</h2>
        {children}
        <div className="flex justify-end gap-3">
          {extra && <div className="mr-auto">{extra}</div>}
          <button type="button" className={BUTTON} onClick={onCancel}>Cancel</button>
          <button className={ACCENT_BUTTON} disabled={disabled}>{action}</button>
        </div>
      </form>
    </dialog>
  );
}

/** The lock on a production connection. */
export function ReadOnly({ on, onChange, what = "You’ll see what each write changes and confirm it." }: { on: boolean; onChange: (on: boolean) => void; what?: string }) {
  const [asking, setAsking] = useState(false);
  return (
    <>
      {on ? <button className={BUTTON} onClick={() => setAsking(true)}><Lock size={16} /> Read only</button> : <button className={BUTTON} onClick={() => onChange(true)}><LockOpen size={16} className="text-warning-text" /> Lock again</button>}
      {asking && (
        <Confirm title="Allow edits on production?" action="Allow edits" onCancel={() => setAsking(false)} onConfirm={() => (setAsking(false), onChange(false))}>
          <p className="font-normal">{what} Production is read only again the next time you open it.</p>
        </Confirm>
      )}
    </>
  );
}

export interface Message {
  kind: "done" | "error";
  text: string;
  reason?: string;
  /** Stays until it's closed. */
  stays?: boolean;
  undo?: () => void;
}

export function Toast({ message, onClose }: { message: Message; onClose: () => void }) {
  useEffect(() => {
    if (message.undo || message.stays) return;
    const t = setTimeout(onClose, message.kind === "error" ? 6000 : 2500);
    return () => clearTimeout(t);
  }, [message, onClose]);
  const bad = message.kind === "error";
  return (
    <div role={bad ? "alert" : "status"} className={`fixed top-[61px] left-1/2 z-80 flex max-w-[420px] -translate-x-1/2 items-center gap-3 rounded-lg border border-line px-3 py-2 ${bad ? "bg-danger-subtle" : "bg-success-subtle"}`}>
      {bad ? <CircleAlert size={14} className="shrink-0 text-danger-text" /> : <CircleCheck size={14} className="shrink-0 text-success-text" />}
      <span className="min-w-0">
        <span className="block text-fg">{message.text}</span>
        {message.reason && <span className="block text-[11px] break-words">{message.reason}</span>}
      </span>
      {message.undo && <button className="h-6 rounded-md bg-accent px-3 text-on-accent hover:bg-accent-hover" onClick={() => (onClose(), message.undo!())}>Undo</button>}
      <button aria-label="Close" className="hover:text-fg" onClick={onClose}><X size={14} /></button>
    </div>
  );
}
