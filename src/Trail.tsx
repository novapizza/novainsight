import { ArrowRight, Copy, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { Engine } from "./api";
import { count } from "./format";
import { BUTTON, ICON_BUTTON } from "./parts";
import { describe, nameColumn, sameStep, type Step, trailSql } from "./sql";
import { type Link, type Row, type Schema, sqlApi, type Table } from "./sqlApi";

const SHOWN = 5;
/** Tables up to this size are quick to search without an index. */
const SMALL = 100_000;

const LINK = "block w-full truncate pb-0.5 text-left text-fg underline decoration-line-strong underline-offset-3 hover:decoration-fg";

interface CardProps {
  db: number;
  schema: Schema;
  step: Step;
  next: Step | undefined;
  last: boolean;
  onGo: (step: Step) => void;
}

/** Rows of another table that point at this one. */
function Incoming({ db, link, table, values, next, onGo }: { db: number; link: Link; table: Table; values: string[]; next: Step | undefined; onGo: (s: Step) => void }) {
  const [wanted, setWanted] = useState(link.indexed || (table.rows ?? Infinity) <= SMALL);
  const [rows, setRows] = useState<Row[] | null>(null);
  const [error, setError] = useState("");
  const key = values.join("\0");
  useEffect(() => {
    if (!wanted) return;
    let live = true;
    sqlApi.lookUp(db, { table: table.id, columns: link.fromColumns, values, limit: SHOWN + 1 }).then((r) => live && setRows(r), (e) => live && setError(String(e)));
    return () => void (live = false);
  }, [db, wanted, key, link, table]);
  const at = (row: Row, num: number) => row[table.columns.findIndex((c) => c.num === num)];
  // With several foreign keys to the same table, the name alone doesn't say which.
  const by = link.fromColumns.map((n) => table.columns.find((c) => c.num === n)?.name).join(", ");
  return (
    <div className="flex flex-col gap-1 pt-1">
      <h4 className="truncate text-[10px]">{table.name} by {by}</h4>
      {!wanted ? <button className={LINK} onClick={() => setWanted(true)}>Look anyway, there’s no index</button> : error ? <span className="text-danger-text">{error}</span> : !rows ? <span>Looking…</span> : !rows.length ? <span>None</span> : null}
      {rows?.slice(0, SHOWN).map((r, i) => {
        const key = table.key.map((n) => at(r, n));
        const text = describe(table, r, link.fromColumns) || "(row)";
        if (!key.length || key.some((v) => v === null)) return <span key={i} className="truncate">{text}</span>;
        const step: Step = { table: table.id, columns: table.key, values: key as string[], via: { link, back: true } };
        return <button key={i} className={`${LINK} ${next && sameStep(step, next) ? "font-bold" : ""}`} onClick={() => onGo(step)}>{text}</button>;
      })}
      {rows && rows.length > SHOWN && <span className="text-[10px]">and more</span>}
    </div>
  );
}

function Card({ db, schema, step, next, last, onGo }: CardProps) {
  const table = schema.tables.find((t) => t.id === step.table);
  const [row, setRow] = useState<Row | null | undefined>();
  const [error, setError] = useState("");
  const [names, setNames] = useState<Record<string, string>>({});
  useEffect(() => {
    let live = true;
    sqlApi.lookUp(db, { table: step.table, columns: step.columns, values: step.values, limit: 1 }).then((r) => live && setRow(r[0] ?? null), (e) => live && setError(String(e)));
    return () => void (live = false);
  }, [db, step]);
  const value = (num: number) => row?.[table!.columns.findIndex((c) => c.num === num)] ?? null;
  const out = !row || !table ? [] : schema.links.filter((l) => l.from === table.id).flatMap((link) => {
    const values = link.fromColumns.map(value);
    const to = schema.tables.find((t) => t.id === link.to);
    return to && values.every((v) => v !== null) ? [{ link, to, values: values as string[] }] : [];
  });
  useEffect(() => {
    let live = true;
    for (const { link, to, values } of out) {
      const show = nameColumn(to);
      if (show && values.length === 1) void sqlApi.names(db, to.id, link.toColumns[0], show.num, values).then(([n]) => live && n?.[1] && setNames((all) => ({ ...all, [`${to.id} ${values[0]}`]: n[1]! })), () => {});
    }
    return () => void (live = false);
  }, [db, row]);
  if (!table) return null;
  const named = nameColumn(table);
  const title = (named && value(named.num)) || step.values.join(", ");
  const incoming = schema.links.filter((l) => l.to === table.id);
  return (
    <section aria-label={`${table.name} ${step.values.join(", ")}`} className={`flex h-[216px] w-[236px] shrink-0 flex-col overflow-auto rounded-lg border bg-content text-[11px] ${last ? "border-accent" : "border-line"}`}>
      <div className="sticky top-0 border-b border-line bg-content px-3 py-2">
        <span className="block truncate text-[10px]">{table.name}</span>
        <h3 className="truncate font-semibold text-fg">{title}</h3>
      </div>
      <div className="flex flex-col gap-1.5 px-3 py-2">
        {error ? <p role="alert" className="text-danger-text">{error}</p> : row === undefined ? "Looking…" : row === null ? "This row isn’t there. It may have been deleted, or your transaction hasn’t been committed." : (
          <>
            {table.columns.map((c, i) => (
              <div key={c.num} className="flex justify-between gap-3">
                <span className="shrink-0">{c.name}</span>
                <span className={`truncate tabular-nums select-text ${row[i] === null ? "text-fg-tertiary" : "text-fg"}`}>{row[i]?.slice(0, 300) ?? "null"}</span>
              </div>
            ))}
            {out.length > 0 && <h4 className="pt-1 text-[10px]">Points at</h4>}
            {out.map(({ link, to, values }, i) => {
              const go: Step = { table: to.id, columns: link.toColumns, values, via: { link, back: false } };
              return <button key={i} className={`${LINK} ${next && sameStep(go, next) ? "font-bold" : ""}`} onClick={() => onGo(go)}>{to.name}, {names[`${to.id} ${values[0]}`] ?? values.join(", ")}</button>;
            })}
            {incoming.map((link, i) => {
              const from = schema.tables.find((t) => t.id === link.from)!;
              const values = link.toColumns.map(value);
              return values.every((v) => v !== null) && <Incoming key={i} db={db} link={link} table={from} values={values as string[]} next={next} onGo={onGo} />;
            })}
          </>
        )}
      </div>
    </section>
  );
}

export function Trail({ db, engine, schema, steps, onSteps, onCopy }: { db: number; engine: Engine; schema: Schema; steps: Step[]; onSteps: (s: Step[]) => void; onCopy: (sql: string) => void }) {
  const end = useRef<HTMLDivElement>(null);
  // `void`: newer browsers return a promise, which React would take for a cleanup.
  useEffect(() => void end.current?.scrollIntoView({ inline: "end", block: "nearest" }), [steps]);
  const sql = trailSql(steps, schema, engine);
  return (
    <section aria-label="Follow the data" className="shrink-0 border-t border-line bg-toolbar p-3.5 pt-2.5">
      <div className="flex items-center gap-3">
        <h2 className="text-sm font-semibold text-fg">Follow the data</h2>
        <span className="mr-auto truncate">{count(steps.length)} {steps.length === 1 ? "row" : "rows"}, the last in {schema.tables.find((t) => t.id === steps.at(-1)?.table)?.name}</span>
        <button className={BUTTON} onClick={() => onCopy(sql)}><Copy size={16} /> Copy trail as SQL</button>
        <button className={ICON_BUTTON} aria-label="Close trail" onClick={() => onSteps([])}><X size={16} /></button>
      </div>
      <div className="flex gap-2 pt-2.5">
        <div className="flex min-w-0 flex-[3] gap-2 overflow-x-auto">
          {steps.map((s, i) => (
            <div key={`${i} ${s.table} ${s.values.join("\0")}`} ref={i === steps.length - 1 ? end : undefined} className="flex shrink-0 items-center gap-2">
              {i > 0 && <ArrowRight size={16} className="shrink-0 text-fg-tertiary" />}
              <Card db={db} schema={schema} step={s} next={steps[i + 1]} last={i === steps.length - 1} onGo={(n) => onSteps([...steps.slice(0, i + 1), n])} />
            </div>
          ))}
        </div>
        <pre className="h-[216px] min-w-[220px] flex-1 overflow-auto rounded-lg border border-line bg-content p-3 font-mono text-[11px] leading-[18px] select-text">{sql}</pre>
      </div>
    </section>
  );
}
