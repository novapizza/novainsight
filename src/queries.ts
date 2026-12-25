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

/** Writes drafts to disk, at most twice a second and in order. */
class Drafts {
  /** The newest text of each connection, also when it's not on disk yet. */
  private texts = new Map<string, string>();
  private waiting = new Set<string>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private last: Promise<void> = Promise.resolve();
  onError: (reason: string) => void = () => {};

  async get(connection: string): Promise<string> {
    const text = this.texts.get(connection);
    if (text !== undefined) return text;
    const kept = (await queriesApi.draft(connection)) ?? "";
    if (!this.texts.has(connection)) this.texts.set(connection, kept);
    return this.texts.get(connection)!;
  }

  set(connection: string, text: string) {
    this.texts.set(connection, text);
    this.waiting.add(connection);
    this.timer ??= setTimeout(() => this.flush(), 500);
  }

  flush() {
    clearTimeout(this.timer);
    this.timer = undefined;
    for (const c of this.waiting) {
      const text = this.texts.get(c)!;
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
