import { invoke } from "@tauri-apps/api/core";
import { usesMock } from "./api";

export interface SavedQuery {
  id: number;
  /** The url of the connection it's for. */
  connection: string;
  name: string;
  sql: string;
}

interface QueriesApi {
  list(): Promise<SavedQuery[]>;
  /** Without an id it's a new one. */
  save(q: Omit<SavedQuery, "id"> & { id: number | null }): Promise<SavedQuery>;
  remove(id: number): Promise<void>;
  /** What was in the editor of a connection. */
  draft(connection: string): Promise<string | null>;
  saveDraft(connection: string, text: string): Promise<void>;
}

function mock(): QueriesApi {
  let list: SavedQuery[] = [{ id: 1, connection: "mock:orders", name: "Latest orders", sql: "select * from orders limit 20" }];
  let ids = 1;
  const drafts = new Map<string, string>();
  return {
    list: async () => [...list].sort((a, b) => a.name.localeCompare(b.name)),
    async save(q) {
      const saved = { ...q, id: q.id ?? ++ids };
      list = [...list.filter((o) => o.id !== saved.id), saved];
      return saved;
    },
    async remove(id) {
      list = list.filter((q) => q.id !== id);
    },
    draft: async (c) => drafts.get(c) ?? null,
    saveDraft: async (c, text) => void drafts.set(c, text),
  };
}

export const queriesApi: QueriesApi = usesMock
  ? mock()
  : {
      list: () => invoke("saved_queries"),
      save: (q) => invoke("save_query", { ...q }),
      remove: (id) => invoke("delete_query", { id }),
      draft: (connection) => invoke("draft", { connection }),
      saveDraft: (connection, text) => invoke("save_draft", { connection, text }),
    };

/** The saved query that has this name already. Names differ in more than case. */
export const sameName = (queries: SavedQuery[], connection: string, name: string) => queries.find((q) => q.connection === connection && q.name.toLowerCase() === name.trim().toLowerCase());

/** What's kept of a connection's editor: the text for the database its address
 *  names, and one for each other database that was written in. A statement is
 *  for the tables of one database, so it doesn't follow to the next one. */
export interface Kept {
  first: string;
  others: Record<string, string>;
}

/** How kept texts start when there's more than the first. No SQL starts like it. */
const SEVERAL = '{"novainsight-drafts":1,';

/** As one text, which is what's stored for a connection. With only the first
 *  database written in, it's that text as it is: so it was before, and a draft
 *  from then still reads. */
export function pack(k: Kept): string {
  const others = Object.fromEntries(Object.entries(k.others).filter(([, text]) => text.trim()));
  return Object.keys(others).length ? `${SEVERAL}${JSON.stringify({ first: k.first, others }).slice(1)}` : k.first;
}

export function unpack(text: string): Kept {
  if (text.startsWith(SEVERAL)) {
    try {
      const { first, others } = JSON.parse(text) as Partial<Kept>;
      if (typeof first === "string" && others && typeof others === "object") return { first, others: Object.fromEntries(Object.entries(others).filter(([, t]) => typeof t === "string")) };
    } catch {
      // Then it's someone's text after all.
    }
  }
  return { first: text, others: {} };
}

/** Writes drafts to disk, at most twice a second and in order. */
class Drafts {
  /** The newest texts of each connection, also when they're not on disk yet. */
  private texts = new Map<string, Kept>();
  private waiting = new Set<string>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private last: Promise<void> = Promise.resolve();
  onError: (reason: string) => void = () => {};

  /** `database` is null for the one the connection's address names. */
  async get(connection: string, database: string | null = null): Promise<string> {
    if (!this.texts.has(connection)) {
      const kept = unpack((await queriesApi.draft(connection)) ?? "");
      if (!this.texts.has(connection)) this.texts.set(connection, kept);
    }
    const kept = this.texts.get(connection)!;
    return database === null ? kept.first : (kept.others[database] ?? "");
  }

  set(connection: string, database: string | null, text: string) {
    const kept = this.texts.get(connection) ?? { first: "", others: {} };
    this.texts.set(connection, database === null ? { ...kept, first: text } : { ...kept, others: { ...kept.others, [database]: text } });
    this.waiting.add(connection);
    this.timer ??= setTimeout(() => this.flush(), 500);
  }

  flush() {
    clearTimeout(this.timer);
    this.timer = undefined;
    for (const c of this.waiting) {
      const text = pack(this.texts.get(c)!);
      this.last = this.last.then(() => queriesApi.saveDraft(c, text)).catch((e) => this.onError(String(e)));
    }
    this.waiting.clear();
  }

  /** For a deleted connection. */
  forget(connection: string) {
    this.texts.delete(connection);
    this.waiting.delete(connection);
  }
}
export const drafts = new Drafts();
