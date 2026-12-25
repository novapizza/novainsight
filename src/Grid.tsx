import { ArrowDown, ArrowUp } from "lucide-react";
import { type KeyboardEvent, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { arrange } from "./sql";
import type { Column, Row } from "./sqlApi";

const HIGH = 28;
const SPARE = 8;

interface Props {
  columns: Column[];
  rows: Row[];
  filter: string;
  /** Columns whose values lead to a row. */
  linked: boolean[];
  /** What to show beside a linked value. */
  nameOf: (column: number, value: string) => string | undefined;
  /** Columns with such names, so they get the room. */
  named: boolean[];
  /** The row a walk started from. */
  from: number | null;
  onFollow: (row: number, column: number) => void;
  /** The rows in view changed. */
  onSee: (rows: number[]) => void;
  onCopy: (value: string) => void;
}

/** Shows any number of rows by drawing only those in view. Arrow keys move,
 *  Enter follows a link, Ctrl or ⌘ C copies the value. */
export function Grid({ columns, rows, filter, linked, nameOf, named, from, onFollow, onSee, onCopy }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 400 });
  const [sort, setSort] = useState<{ column: number; down: boolean } | null>(null);
  const [at, setAt] = useState({ row: 0, column: 0 });
  // `rows` is a new array with every batch.
  const order = useMemo(() => arrange(rows, columns, filter, sort), [rows, columns, filter, sort]);
  const widths = useMemo(() => columns.map((c, i) => {
    const longest = rows.slice(0, 100).reduce((n, r) => Math.max(n, Math.min(60, r[i]?.length ?? 4)), 0);
    return Math.max(72, Math.min(420, Math.max(c.name.length * 7.4 + 20, longest * 7.8) + 28 + (named[i] ? 120 : 0)));
  }), [columns, named, rows.length > 0]);
  const template = widths.map((w) => `${Math.round(w)}px`).join(" ") + " minmax(0, 1fr)";
  const wide = widths.reduce((a, b) => a + b, 0);

  useLayoutEffect(() => {
    const el = box.current!;
    const see = () => setView({ top: el.scrollTop, height: el.clientHeight });
    const watch = new ResizeObserver(see);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);

  const first = Math.max(0, Math.floor(view.top / HIGH) - SPARE);
  const last = Math.min(order.length, Math.ceil((view.top + view.height) / HIGH) + SPARE);
  const seen = order.slice(first, last);
  const seenKey = `${first} ${last} ${order.length} ${sort?.column} ${sort?.down} ${filter}`;
  useEffect(() => onSee(seen), [seenKey, onSee]);

  const row = Math.min(at.row, order.length - 1);
  const go = (r: number, c: number) => {
    const next = { row: Math.max(0, Math.min(order.length - 1, r)), column: Math.max(0, Math.min(columns.length - 1, c)) };
    setAt(next);
    const el = box.current!;
    const top = next.row * HIGH;
    // The header covers the first row's height.
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + 2 * HIGH > el.scrollTop + el.clientHeight) el.scrollTop = top + 2 * HIGH - el.clientHeight;
    const left = widths.slice(0, next.column).reduce((a, b) => a + b, 0);
    if (left < el.scrollLeft) el.scrollLeft = left;
    else if (left + widths[next.column] > el.scrollLeft + el.clientWidth) el.scrollLeft = left + widths[next.column] - el.clientWidth;
  };
  const onKeyDown = (e: KeyboardEvent) => {
    // A focused column header keeps its own keys.
    if (e.target !== e.currentTarget || row < 0) return;
    const page = Math.max(1, Math.floor(view.height / HIGH) - 2);
    const mod = e.ctrlKey || e.metaKey;
    const moves: Record<string, [number, number]> = { ArrowDown: [mod ? order.length : row + 1, at.column], ArrowUp: [mod ? 0 : row - 1, at.column], ArrowLeft: [row, mod ? 0 : at.column - 1], ArrowRight: [row, mod ? columns.length : at.column + 1], PageDown: [row + page, at.column], PageUp: [row - page, at.column], Home: [mod ? 0 : row, 0], End: [mod ? order.length : row, columns.length] };
    const value = rows[order[row]]?.[at.column];
    if (moves[e.key]) go(...moves[e.key]);
    else if (e.key === "Enter" && linked[at.column] && value !== null) onFollow(order[row], at.column);
    else if (mod && e.key.toLowerCase() === "c") onCopy(value ?? "");
    else return;
    e.preventDefault();
  };

  return (
    <div
      ref={box}
      role="grid"
      aria-label="Results"
      aria-rowcount={order.length + 1}
      aria-colcount={columns.length}
      aria-activedescendant={row >= first && row < last ? `cell-${row}-${at.column}` : undefined}
      tabIndex={0}
      onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}
      onKeyDown={onKeyDown}
      className="group/grid min-h-[140px] flex-1 overflow-auto bg-content tabular-nums outline-none!"
    >
      <div style={{ minWidth: wide }}>
        <div role="row" aria-rowindex={1} className="sticky top-0 z-10 grid border-b border-line bg-toolbar" style={{ gridTemplateColumns: template, height: HIGH }}>
          {columns.map((c, i) => {
            const on = sort?.column === i;
            return (
              <div key={i} role="columnheader" aria-sort={on ? (sort.down ? "descending" : "ascending") : "none"} className="min-w-0">
                <button onClick={() => setSort(on && sort.down ? null : { column: i, down: on })} className={`flex h-full w-full items-center gap-1 px-3 font-semibold hover:text-fg ${on ? "text-fg" : ""} ${c.numeric && !named[i] ? "justify-end" : ""}`}>
                  <span className="truncate">{c.name}</span>
                  {on && (sort.down ? <ArrowDown size={12} className="shrink-0" /> : <ArrowUp size={12} className="shrink-0" />)}
                </button>
              </div>
            );
          })}
        </div>
        <div className="relative" style={{ height: order.length * HIGH }}>
          {seen.map((r, k) => {
            const n = first + k;
            return (
              <div key={r} role="row" aria-rowindex={n + 2} className={`absolute inset-x-0 grid border-b border-line-subtle ${r === from ? "bg-elevated-hover" : ""}`} style={{ top: n * HIGH, height: HIGH, gridTemplateColumns: template }}>
                {rows[r].map((v, c) => {
                  const link = linked[c] && v !== null;
                  const name = link && named[c] ? nameOf(c, v) : undefined;
                  return (
                    <div
                      key={c}
                      id={`cell-${n}-${c}`}
                      role="gridcell"
                      aria-selected={n === row && c === at.column}
                      onClick={() => setAt({ row: n, column: c })}
                      className={`flex min-w-0 items-center gap-1.5 px-3 text-fg ${columns[c].numeric && !named[c] ? "justify-end" : ""} ${n === row && c === at.column ? "group-focus/grid:outline-2 group-focus/grid:-outline-offset-2 group-focus/grid:outline-accent" : ""}`}
                    >
                      {v === null ? <span className="text-fg-tertiary">null</span> : link ? <span onClick={() => onFollow(r, c)} className="max-w-full shrink-0 truncate underline decoration-line-strong underline-offset-3 hover:decoration-fg">{v.slice(0, 200)}</span> : <span className="truncate">{v.slice(0, 300)}</span>}
                      {name && <span className="truncate text-fg-secondary">{name}</span>}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
        {!order.length && <p className="sticky left-0 p-6 text-center">{rows.length ? "No rows match this filter." : "No rows."}</p>}
      </div>
    </div>
  );
}
