import { CircleAlert } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { Connection } from "./api";
import { connectionsApi } from "./connections";

/** Whether a connection's server answered the last time it was asked. */
export type Status = { state: "checking" } | { state: "up"; server: string; ms: number; at: number } | { state: "down"; reason: string; at: number };

const clock = (at: number) => new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

/** A status in words, for a tooltip and for those who don't see the mark. */
export function statusText(s: Status | undefined, time: (at: number) => string = clock): string {
  if (!s || s.state === "checking") return "Checking whether the server answers…";
  if (s.state === "down") return `Can’t connect. ${s.reason} Checked at ${time(s.at)}.`;
  return `${s.server || "The server"} answered in ${s.ms < 1000 ? `${s.ms} ms` : `${(s.ms / 1000).toFixed(1)} s`}. Checked at ${time(s.at)}.`;
}

/** The status of every connection by its `url`. Each is asked once when it
 *  first shows, and again only when `check` is called: a server isn't signed
 *  in to over and over behind the user's back. */
export function useStatus(connections: Connection[]) {
  const [status, setStatus] = useState<Record<string, Status>>({});
  /** How often each was asked. Only the last answer counts. */
  const asked = useRef(new Map<string, number>());
  const check = useCallback((list: Connection[]) => {
    for (const { url } of list) {
      const n = (asked.current.get(url) ?? 0) + 1;
      asked.current.set(url, n);
      const set = (s: Status) => asked.current.get(url) === n && setStatus((all) => ({ ...all, [url]: s }));
      set({ state: "checking" });
      connectionsApi.status(url).then((r) => set({ state: "up", ...r, at: Date.now() }), (e) => set({ state: "down", reason: String(e), at: Date.now() }));
    }
  }, []);
  useEffect(() => check(connections.filter((c) => !asked.current.has(c.url))), [connections, check]);
  return { status, check };
}

/** Shape as well as colour tells the states apart. The words are `statusText`'s. */
export function StatusMark({ status, selected }: { status: Status | undefined; selected: boolean }) {
  // On the accent of the open connection, green alone is hard to see in the light theme.
  const dot = status?.state === "up" ? `bg-success-text ${selected ? "ring-2 ring-on-accent" : ""}` : `motion-safe:animate-pulse ${selected ? "bg-on-accent" : "bg-fg-tertiary"}`;
  return (
    <span aria-hidden className="flex size-3 shrink-0 items-center justify-center">
      {status?.state === "down" ? <CircleAlert size={12} className={selected ? "" : "text-danger-text"} /> : <span className={`size-2 rounded-full ${dot}`} />}
    </span>
  );
}
