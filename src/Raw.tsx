import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { rawLine, rawWidths } from "./sql";
import type { Column, Row } from "./sqlApi";

const HIGH = 18;
const SPARE = 20;

/** A result as plain text. Only the lines in view are written out. */
export function Raw({ columns, rows, order }: { columns: Column[]; rows: Row[]; order: number[] }) {
  const box = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 400 });
  useLayoutEffect(() => {
    const el = box.current!;
    const watch = new ResizeObserver(() => setView({ top: el.scrollTop, height: el.clientHeight }));
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  const widths = useMemo(() => rawWidths(columns, rows), [columns, rows]);
  const wide = widths.reduce((a, w) => a + w + 3, 0);
  const first = Math.max(0, Math.floor(view.top / HIGH) - SPARE);
  const last = Math.min(order.length, Math.ceil((view.top + view.height) / HIGH) + SPARE);
  return (
    <div ref={box} role="region" aria-label="Results as text" tabIndex={0} onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })} className="min-h-[140px] flex-1 overflow-auto bg-content font-mono text-[11px] leading-[18px] font-normal whitespace-pre text-fg outline-none! select-text">
      <div className="w-max min-w-full" style={{ minWidth: `calc(${Math.min(wide, 20_000)}ch + 28px)` }}>
        <div className="sticky top-0 border-b border-line bg-toolbar px-3.5 font-semibold">{rawLine(columns.map((c) => c.name), columns, widths)}</div>
        <div className="relative px-3.5" style={{ height: order.length * HIGH }}>
          <div style={{ paddingTop: first * HIGH }}>
            {order.slice(first, last).map((r) => <div key={r} style={{ height: HIGH }}>{rawLine(rows[r], columns, widths)}</div>)}
          </div>
        </div>
        {!order.length && <p className="sticky left-0 p-6 text-center font-sans">{rows.length ? "No rows match this filter." : "No rows."}</p>}
      </div>
    </div>
  );
}
