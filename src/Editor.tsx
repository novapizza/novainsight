import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { MSSQL, PostgreSQL, sql } from "@codemirror/lang-sql";
import { bracketMatching, HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { setDiagnostics } from "@codemirror/lint";
import { Compartment, EditorState, RangeSetBuilder } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, keymap, placeholder, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { type Ref, useEffect, useImperativeHandle, useRef } from "react";
import type { Engine } from "./api";
import { mainSchema, script, statementAt, statements } from "./sql";
import type { Schema } from "./sqlApi";

export const runKey = /mac/i.test(navigator.platform) ? "⌘ ↵" : "Ctrl ↵";

const colours = HighlightStyle.define([
  { tag: [tags.keyword, tags.operatorKeyword, tags.modifier], color: "var(--color-fg)", fontWeight: "700" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--color-code-string)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--color-code-number)" },
  { tag: tags.comment, color: "var(--color-fg-tertiary)" },
]);

/** `small` is as high as its text, for a statement that's there to be changed a little. */
const theme = (small: boolean) => EditorView.theme({
  "&": { maxHeight: small ? "30vh" : "38vh", minHeight: small ? "0" : "104px", color: "var(--color-fg-secondary)", fontSize: "13px" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "22px" },
  ".cm-content": { padding: small ? "8px 0" : "12px 0", caretColor: "var(--color-fg)" },
  ".cm-line": { padding: "0 16px", borderLeft: "2px solid transparent" },
  ".cm-line.cm-now": { borderLeftColor: "var(--color-accent)" },
  ".cm-placeholder": { color: "var(--color-fg-tertiary)" },
  ".cm-tooltip": { border: "1px solid var(--color-line)", borderRadius: "8px", backgroundColor: "var(--color-elevated)", color: "var(--color-fg-secondary)", overflow: "hidden" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { fontFamily: "var(--font-mono)", fontSize: "12px" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { padding: "3px 10px" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--color-accent)", color: "var(--color-on-accent)" },
  ".cm-diagnostic-error": { borderLeft: "0", padding: "6px 10px" },
});

/** Marks the statement that would run, when there's more than one. */
const now = (engine: Engine) => ViewPlugin.fromClass(
  class {
    marks: DecorationSet;
    constructor(view: EditorView) {
      this.marks = this.mark(view);
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.selectionSet) this.marks = this.mark(u.view);
    }
    mark({ state }: EditorView) {
      const b = new RangeSetBuilder<Decoration>();
      const text = state.doc.toString();
      const s = state.selection.main.empty && statements(text, engine).length > 1 ? statementAt(text, state.selection.main.head, engine) : undefined;
      if (s) for (let l = state.doc.lineAt(s.from); ; l = state.doc.line(l.number + 1)) {
        b.add(l.from, l.from, Decoration.line({ class: "cm-now" }));
        if (l.to >= s.to) break;
      }
      return b.finish();
    }
  },
  { decorations: (p) => p.marks },
);

export interface EditorHandle {
  /** What to run: the selection, or the statement at the cursor. */
  chosen(): { sql: string; from: number; saved?: number } | null;
  /** What Run runs, one after the other: all of the selection, or the statement
   *  at the cursor. Marks a line that can't be run here, and says so. */
  script(): { list: { sql: string; from: number }[]; refused?: string };
  /** Puts a statement after the others, or in place of `old` when nothing else is there. */
  put(sql: string, old: string, saved?: number): { sql: string; from: number };
  /** Remembers which saved query the statement at `from` is. */
  mark(from: number, saved: number): void;
  /** Marks where a statement went wrong and puts the cursor there. */
  fail(at: number, message: string): void;
  focus(): void;
}

interface Props {
  ref: Ref<EditorHandle>;
  engine: Engine;
  text: string;
  schema: Schema | null;
  /** Only as high as its text, and it doesn't take the focus when it appears. */
  small?: boolean;
  onChange: (text: string) => void;
  onRun: () => void;
  onStop: () => void;
}

const language = (schema: Schema | null, engine: Engine) => {
  const names: Record<string, Record<string, string[]>> = {};
  for (const t of schema?.tables ?? []) (names[t.schema] ??= {})[t.name] = t.columns.map((c) => c.name);
  return sql({ dialect: engine === "sqlserver" ? MSSQL : PostgreSQL, schema: names, defaultSchema: mainSchema(engine) });
};

function setProblem(v: EditorView, at: number, message: string) {
  const from = Math.min(at, v.state.doc.length);
  const word = v.state.wordAt(from);
  const to = Math.min(word?.to ?? from + 1, v.state.doc.length);
  v.dispatch(setDiagnostics(v.state, [{ from, to, severity: "error", message }]), { selection: { anchor: from }, scrollIntoView: true });
}

export function Editor({ ref, engine, text, schema, small = false, onChange, onRun, onStop }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView>(null);
  const names = useRef(new Compartment());
  /** Where the saved queries that were opened start, by id. They move with the text. */
  const marks = useRef(new Map<number, number>());
  // The editor is made once and calls whatever these are by then.
  const latest = useRef({ onChange, onRun, onStop });
  useEffect(() => void (latest.current = { onChange, onRun, onStop }));
  /** What's in it now, for when React mounts it a second time. */
  const doc = useRef(text);

  useEffect(() => {
    const v = new EditorView({
      parent: box.current!,
      state: EditorState.create({
        doc: doc.current,
        selection: { anchor: doc.current.length },
        extensions: [
          keymap.of([{ key: "Mod-Enter", run: () => (latest.current.onRun(), true) }]),
          keymap.of([...closeBracketsKeymap, ...completionKeymap, ...historyKeymap, { key: "Escape", run: () => (latest.current.onStop(), false) }, ...defaultKeymap]),
          history(),
          closeBrackets(),
          bracketMatching(),
          autocompletion({ icons: false }),
          EditorView.lineWrapping,
          EditorView.contentAttributes.of({ "aria-label": "SQL", spellcheck: "false" }),
          placeholder(`Write SQL, then press ${runKey}`),
          names.current.of(language(null, engine)),
          syntaxHighlighting(colours),
          theme(small),
          now(engine),
          EditorView.updateListener.of((u) => {
            if (!u.docChanged) return;
            for (const [id, at] of marks.current) marks.current.set(id, u.changes.mapPos(at));
            doc.current = u.state.doc.toString();
            latest.current.onChange(doc.current);
          }),
        ],
      }),
    });
    view.current = v;
    if (!small) v.focus();
    return () => v.destroy();
  }, []);

  useEffect(() => view.current?.dispatch({ effects: names.current.reconfigure(language(schema, engine)) }), [schema, engine]);

  useImperativeHandle(ref, () => ({
    chosen() {
      const { state } = view.current!;
      const text = state.doc.toString();
      const s = state.selection.main;
      // Without the semicolon at the end, which isn't another statement.
      const range = s.empty ? statementAt(text, s.head, engine) : (() => {
        const inside = statements(text.slice(s.from, s.to), engine);
        return inside.length ? { from: s.from + inside[0].from, to: s.from + inside.at(-1)!.to } : undefined;
      })();
      if (!range) return null;
      const saved = [...marks.current].find(([, at]) => at >= range.from && at < range.to)?.[0];
      return { sql: text.slice(range.from, range.to), from: range.from, saved };
    },
    script() {
      // What was wrong the last time may not be any more.
      view.current!.dispatch(setDiagnostics(view.current!.state, []));
      const { state } = view.current!;
      const s = state.selection.main;
      if (s.empty) {
        const text = state.doc.toString();
        const at = statementAt(text, s.head, engine);
        return { list: at ? [{ sql: text.slice(at.from, at.to), from: at.from }] : [] };
      }
      const text = state.sliceDoc(s.from, s.to);
      const { ranges, refused } = script(text, engine);
      if (!refused) return { list: ranges.map((r) => ({ sql: text.slice(r.from, r.to), from: s.from + r.from })) };
      const line = text.slice(refused.from, refused.to).trim();
      const message = engine === "sqlserver" ? `“${line}” would run a batch several times, which isn’t supported here. Nothing was run.` : `“${line.split(/\s/)[0]}” is a command for psql, which isn’t supported here. Nothing was run.`;
      setProblem(view.current!, s.from + refused.from, message);
      return { list: [], refused: message };
    },
    put(add, old, saved) {
      const v = view.current!;
      const text = v.state.doc.toString();
      const alone = !text.trim() || text === old;
      const before = alone ? "" : `${text.trimEnd().replace(/;?$/, ";")}\n\n`;
      // A comment on the last line would swallow the semicolon.
      const safe = alone || statements(`${before}${add}`, engine).length > statements(text, engine).length ? before : `${text.trimEnd()}\n${engine === "sqlserver" ? "GO" : ";"}\n\n`;
      // Only what's new is inserted, so what's there keeps its place.
      const kept = alone ? 0 : text.trimEnd().length;
      if (alone) marks.current.clear();
      v.dispatch({ changes: { from: kept, to: v.state.doc.length, insert: safe.slice(kept) + add }, selection: { anchor: safe.length + add.length }, scrollIntoView: true });
      if (saved !== undefined) marks.current.set(saved, safe.length);
      return { sql: add, from: safe.length };
    },
    mark: (from, saved) => void marks.current.set(saved, from),
    fail: (at, message) => setProblem(view.current!, at, message),
    focus: () => view.current?.focus(),
  }), [engine]);

  return <div ref={box} className="shrink-0 border-b border-line bg-content select-text" />;
}
