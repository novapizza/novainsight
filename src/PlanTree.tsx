import { ArrowUpDown, Box, Copy, GitMerge, Key, type LucideIcon, Search, Sigma, Table, TriangleAlert } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { count } from "./format";
import { ICON_BUTTON } from "./parts";
import type { Flag, Kind, PlanStatement, PlanStep } from "./plan";

// A plan as a tree, read from left to right like the server's own tools draw
// it. The cards and what's on them come from NovaPad's plan preview.

const ICONS: Record<Kind, LucideIcon> = { scan: Table, seek: Search, lookup: Key, join: GitMerge, sort: ArrowUpDown, group: Sigma, other: Box };
/** A step with this much of the cost is where to look first. */
const COSTLY = 0.2;
// Every card is this big, so where they go follows from the plan alone.
const WIDE = 184;
const HIGH = 88;
const ACROSS = 56;
const DOWN = 16;
const EDGE = 16;
/** A list in a step's details shows this many lines, and says how many it leaves out. */
const LINES = 12;

const short = (n: number) => n.toLocaleString("en-US", { maximumSignificantDigits: 6 });
const part = (share: number) => `${(share * 100).toFixed(1)}%`;
const rowsOf = (s: PlanStep) => (s.actual === undefined ? `${count(s.rows)} ${Math.round(s.rows) === 1 ? "row" : "rows"}` : `${count(s.actual)} rows, ${count(s.rows)} expected`);

export interface Placed {
  step: PlanStep;
  x: number;
  y: number;
  /** The step that takes its rows. */
  to: Placed | null;
}

/** Where each step goes: its inputs to the right of it, the first one level with it. */
export function place(root: PlanStep): { cards: Placed[]; width: number; height: number } {
  const cards: Placed[] = [];
  let rows = 0;
  let deepest = 0;
  const put = (step: PlanStep, depth: number, to: Placed | null): Placed => {
    const card: Placed = { step, x: depth * (WIDE + ACROSS), y: 0, to };
    cards.push(card);
    deepest = Math.max(deepest, depth);
    const inputs = step.inputs.map((i) => put(i, depth + 1, card));
    card.y = inputs.length ? inputs[0].y : rows++ * (HIGH + DOWN);
    return card;
  };
  put(root, 0, null);
  return { cards, width: deepest * (WIDE + ACROSS) + WIDE, height: rows * (HIGH + DOWN) - DOWN };
}

/** The line from a step to the one that takes its rows. Thicker for more rows. */
function Flow({ card }: { card: Placed }) {
  const to = card.to!;
  const rows = card.step.actual ?? card.step.rows;
  const thick = Math.max(1.5, Math.min(Math.log(Math.max(rows, 1)), 10));
  const [fromX, fromY, toX, toY] = [card.x, card.y + HIGH / 2, to.x + WIDE + 2, to.y + HIGH / 2];
  const head = toX + thick + 4;
  return (
    <g>
      <title>{rowsOf(card.step)}</title>
      <path d={`M${fromX},${fromY}H${toX + ACROSS / 2}V${toY}H${head}`} strokeWidth={thick} fill="none" strokeLinejoin="round" className="stroke-fg-disabled" />
      <polygon points={`${toX},${toY} ${head},${toY - thick / 2 - 3} ${head},${toY + thick / 2 + 3}`} className="fill-fg-disabled" />
    </g>
  );
}

/** All there is to know of a step, beside its card while the pointer or the focus is on it. */
function Details({ step, at }: { step: PlanStep; at: DOMRect }) {
  const wide = 340;
  const box = useRef<HTMLDivElement>(null);
  const [high, setHigh] = useState(0);
  useLayoutEffect(() => setHigh(box.current?.offsetHeight ?? 0), [step]);
  const [w, h] = [window.innerWidth, window.innerHeight];
  // Next to the card when there's room, where it can be as high as the window. Else under or over it.
  const beside = at.right + 8 + wide + 8 <= w ? at.right + 8 : at.left - 8 - wide >= 8 ? at.left - 8 - wide : null;
  const left = Math.max(8, Math.min(at.left + at.width / 2 - wide / 2, w - wide - 8));
  const style = beside !== null ? { left: beside, top: Math.max(8, Math.min(at.top, h - high - 8)), maxHeight: h - 16 } : at.top > h - at.bottom ? { left, bottom: h - at.top + 8, maxHeight: at.top - 16 } : { left, top: at.bottom + 8, maxHeight: h - at.bottom - 16 };
  const facts: [string, string][] = [["Own cost", `${short(step.cost)}, ${part(step.share)} of the plan`], ["Rows", rowsOf(step)], ["Runs", step.runs === 1 ? "Once" : `${count(step.runs)} times`], ...step.facts];
  return createPortal(
    <div ref={box} role="tooltip" style={{ ...style, width: wide }} className="pointer-events-none fixed z-90 overflow-hidden rounded-lg border border-line bg-elevated p-2.5 text-[11px]">
      <p className="font-semibold text-fg">{step.op}</p>
      {step.detail && <p>{step.detail}</p>}
      {step.about && <p className="mt-1 font-normal leading-[16px]">{step.about}</p>}
      <dl className="mt-1.5 border-t border-line-subtle">
        {facts.map(([label, value]) => (
          <div key={label} className="flex justify-between gap-3 border-b border-line-subtle py-0.5 last:border-0">
            <dt className="shrink-0">{label}</dt>
            <dd className="text-right break-all text-fg tabular-nums">{value}</dd>
          </div>
        ))}
      </dl>
      {step.code.map(([caption, code]) => {
        const all = code.split("\n");
        // Not for one line more: saying so takes a line too.
        const lines = all.length > LINES + 1 ? all.slice(0, LINES) : all;
        return (
          <div key={caption} className="mt-1.5 border-t border-line-subtle pt-1.5">
            <p className="text-[10px]">{caption}</p>
            {all.length === 1 ? <p className="line-clamp-6 font-mono break-all text-fg">{code}</p> : lines.map((line, i) => <p key={i} className="truncate font-mono text-fg">{line}</p>)}
            {lines.length < all.length && <p className="text-[10px]">and {count(all.length - lines.length)} more</p>}
          </div>
        );
      })}
    </div>,
    document.body,
  );
}

function Tree({ root, levels, active }: { root: PlanStep; /** The worst flag of each step that has one. */ levels: Map<string, Flag["level"]>; active: string | null }) {
  const { cards, width, height } = useMemo(() => place(root), [root]);
  const [shown, setShown] = useState<{ step: PlanStep; at: DOMRect } | null>(null);
  const buttons = useRef(new Map<string, HTMLButtonElement>());
  useEffect(() => {
    if (active) buttons.current.get(active)?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [active]);
  return (
    <div className="overflow-x-auto rounded-lg border border-line" onScroll={() => setShown(null)}>
      <div className="relative" style={{ width: width + EDGE * 2, height: height + EDGE * 2 }}>
        <svg aria-hidden width={width} height={height} overflow="visible" className="absolute" style={{ left: EDGE, top: EDGE }}>
          {cards.map((c) => c.to && <Flow key={c.step.id} card={c} />)}
        </svg>
        {cards.map(({ step, x, y }) => {
          const level = levels.get(step.id);
          const costly = step.share >= COSTLY;
          const Icon = ICONS[step.kind];
          const show = (e: { currentTarget: HTMLElement }) => setShown({ step, at: e.currentTarget.getBoundingClientRect() });
          return (
            <button
              key={step.id}
              type="button"
              ref={(el) => void (el ? buttons.current.set(step.id, el) : buttons.current.delete(step.id))}
              aria-label={[step.op, step.detail, step.on, `${part(step.share)} of the cost`, rowsOf(step), level && "has something to look at"].filter(Boolean).join(", ")}
              onMouseEnter={show}
              onFocus={show}
              onMouseLeave={() => setShown(null)}
              onBlur={() => setShown(null)}
              style={{ left: x + EDGE, top: y + EDGE, width: WIDE, height: HIGH }}
              className={`absolute flex flex-col rounded-lg border text-left ${level === "high" ? "bg-danger-subtle" : level || costly ? "bg-warning-subtle" : "bg-toolbar"} ${active === step.id ? "border-accent ring-1 ring-accent" : "border-line hover:border-line-strong"}`}
            >
              <span className="flex h-7 shrink-0 items-center gap-2 px-2.5">
                <Icon size={14} className="shrink-0 text-fg-tertiary" />
                <span className="min-w-0 flex-1 truncate text-[11px] font-semibold text-fg">{step.op}</span>
                {level && <TriangleAlert size={14} className={`shrink-0 ${level === "high" ? "text-danger-text" : "text-warning-text"}`} />}
              </span>
              <span className="flex min-h-0 flex-1 flex-col justify-between border-t border-line px-2.5 py-1.5 text-[10px]">
                <span className={`truncate ${step.on ? "font-mono" : ""}`}>{step.on ?? step.detail ?? "\u00a0"}</span>
                <span className="flex items-center gap-2">
                  <span className="h-1 flex-1 overflow-hidden rounded-full bg-line-strong"><span className={`block h-full rounded-full ${costly ? "bg-warning-text" : "bg-fg-secondary"}`} style={{ width: part(step.share) }} /></span>
                  <span className={`w-9 text-right tabular-nums ${costly ? "text-warning-text" : ""}`}>{part(step.share)}</span>
                </span>
                <span className="truncate tabular-nums">{rowsOf(step)}{step.runs > 1 && `, ${count(step.runs)} times`}</span>
              </span>
            </button>
          );
        })}
      </div>
      {shown && <Details step={shown.step} at={shown.at} />}
    </div>
  );
}

function Statement({ statement: s, label, onCopy }: { statement: PlanStatement; /** Which of several it is. */ label: string | null; onCopy: (text: string, done: string) => void }) {
  const [active, setActive] = useState<string | null>(null);
  const levels = useMemo(() => {
    const worst = new Map<string, Flag["level"]>();
    // The high ones come first, and the first one stays.
    for (const f of s.flags) if (f.step !== undefined && !worst.has(f.step)) worst.set(f.step, f.level);
    return worst;
  }, [s]);
  return (
    <section className="flex flex-col gap-3">
      {label && <h3 className="font-semibold text-fg">{label}</h3>}
      {label && s.sql && <pre className="max-h-24 overflow-auto rounded-lg border border-line bg-toolbar px-3 py-2 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg select-text">{s.sql}</pre>}
      {s.root && (
        <p className="flex flex-wrap gap-x-4 gap-y-1 text-[11px] tabular-nums">
          <span>{count(s.steps)} {s.steps === 1 ? "step" : "steps"}</span>
          <span>Cost {short(s.cost)}</span>
          <span>{s.flags.length ? `${s.flags.length} ${s.flags.length === 1 ? "thing" : "things"} to look at` : "Nothing stands out"}</span>
        </p>
      )}
      {s.flags.map((f, i) => {
        const words = (
          <>
            <TriangleAlert size={14} className={`mt-0.5 shrink-0 ${f.level === "high" ? "text-danger-text" : "text-warning-text"}`} />
            <span className="min-w-0">
              <span className="block text-[11px] font-semibold text-fg">{f.title}</span>
              <span className="block max-w-[88ch] font-normal leading-[18px] break-words">{f.text}</span>
            </span>
          </>
        );
        const look = "flex w-full shrink-0 items-start gap-2.5 rounded-lg border bg-toolbar px-3 py-2 text-left";
        // One about a step shows where it is.
        return f.step === undefined ? <div key={i} className={`${look} border-line`}>{words}</div> : <button key={i} aria-pressed={active === f.step} onClick={() => setActive(f.step!)} className={`${look} hover:bg-toolbar-hover ${active === f.step ? "border-accent" : "border-line"}`}>{words}</button>;
      })}
      {s.indexes.length > 0 && (
        <div className="flex flex-col gap-2">
          <h4 className="font-semibold text-fg">{s.indexes.length === 1 ? "An index the server asks for" : "Indexes the server asks for"}</h4>
          {s.indexes.map((index) => (
            <div key={index.sql}>
              <div className="flex items-start gap-2">
                <pre className="min-w-0 flex-1 overflow-auto rounded-lg border border-line bg-toolbar px-3 py-2 font-mono text-[11px] leading-[18px] whitespace-pre-wrap text-fg select-text">{index.sql}</pre>
                <button className={ICON_BUTTON} aria-label="Copy this index" onClick={() => onCopy(index.sql, "Index copied")}><Copy size={16} /></button>
              </div>
              {index.impact !== null && <p className="mt-1 text-[11px] font-normal">The server expects it to take about {Math.round(index.impact)}% off this statement’s cost. It also has to be kept up with every write.</p>}
            </div>
          ))}
        </div>
      )}
      {s.root ? <Tree root={s.root} levels={levels} active={active} /> : <p>The server runs this one without a plan.</p>}
    </section>
  );
}

/** How the server would run what was asked: what stands out, then one tree for each statement. */
export function PlanTree({ plan, onCopy }: { plan: PlanStatement[]; onCopy: (text: string, done: string) => void }) {
  return (
    <div role="region" aria-label="Plan" className="flex min-h-[140px] flex-1 flex-col gap-5 overflow-auto p-3.5">
      <p className="text-[11px]">This is what the server expects to do. Nothing was run.</p>
      {plan.map((s, i) => <Statement key={i} statement={s} label={plan.length > 1 ? `Statement ${i + 1} of ${plan.length}` : null} onCopy={onCopy} />)}
    </div>
  );
}
