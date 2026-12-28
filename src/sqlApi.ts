import { Channel, invoke } from "@tauri-apps/api/core";
import { type Server, usesMock } from "./api";
import { mockSql } from "./mockSql";

export interface Column {
  name: string;
  type: string;
  numeric: boolean;
  /** The table and column it comes from, when it's not computed. */
  table: number | null;
  num: number | null;
}

/** Values as the server writes them, null for NULL. */
export type Row = (string | null)[];

export type Transaction = "none" | "open" | "failed";

export interface Outcome {
  rows: number;
  elapsedMs: number;
  truncated: boolean;
  cut: boolean;
  notices: string[];
  transaction: Transaction;
  /** It returned columns, even if no rows. */
  hasColumns: boolean;
}

export interface SqlError {
  kind: "failed" | "readOnly" | "confirm" | "stopped" | "timedOut" | "tooBig";
  message: string;
  help: string | null;
  /** In characters from 1, inside the statement that ran. */
  position: number | null;
  transaction: Transaction;
}

export interface Table {
  id: number;
  schema: string;
  name: string;
  kind: "table" | "view" | "foreign";
  /** An estimate. */
  rows: number | null;
  columns: { num: number; name: string; type: string }[];
  /** Numbers of the primary key's columns. */
  key: number[];
}

/** A foreign key. */
export interface Link {
  from: number;
  fromColumns: number[];
  to: number;
  toColumns: number[];
  indexed: boolean;
}

/** A schema, whether or not it holds tables. */
export interface Namespace {
  name: string;
  /** The server's own, like `pg_catalog` or `sys`. Its tables are read when it's opened. */
  system: boolean;
}

/** A database on the same server. */
export interface DatabaseName {
  name: string;
  /** The one this connection is in. */
  current: boolean;
  /** This user may connect to it. */
  open: boolean;
  /** The server's own, like `master`. */
  system: boolean;
}

export interface Schema {
  version: string;
  /** The database these are in. */
  database: string;
  /** Every schema this user may use, with or without tables. */
  schemas: Namespace[];
  /** Tables of the schemas that aren't the server's own. */
  tables: Table[];
  links: Link[];
  /** There are more tables or columns than these. */
  more?: boolean;
}

export interface LookUp {
  table: number;
  columns: number[];
  values: string[];
  limit: number;
}

export type Event = { kind: "columns"; data: Column[] } | { kind: "rows"; data: Row[] };

export type Format = { kind: "csv"; /** Text can't become a formula. */ safe: boolean } | { kind: "json" };

export interface Exported {
  path: string;
  rows: number;
  elapsedMs: number;
  transaction: Transaction;
}

export interface SqlApi {
  /** `database` is another one on the same server than the address names. */
  open(url: string, readOnly: boolean, database?: string | null): Promise<Server>;
  close(id: number): Promise<void>;
  setReadOnly(id: number, on: boolean): Promise<void>;
  /** Rejects with a SqlError. */
  run(id: number, sql: string, confirmed: boolean, on: (e: Event) => void): Promise<Outcome>;
  /** Asks for a file and puts everything the query returns in it. null when
   *  the user doesn't pick one. Rejects with a SqlError. */
  export(id: number, sql: string, format: Format, name: string, onRows: (rows: number) => void): Promise<Exported | null>;
  stop(id: number): Promise<void>;
  /** How the server would run a statement, as it tells it: JSON from
   *  PostgreSQL, XML from SQL Server. Nothing is run. Rejects with a SqlError. */
  plan(id: number, sql: string): Promise<string>;
  schema(id: number): Promise<Schema>;
  /** The databases of the server this connection is on. */
  databases(id: number): Promise<DatabaseName[]>;
  /** The tables of one schema, the server's own too. They aren't in `schema`. */
  tablesIn(id: number, schema: string): Promise<Table[]>;
  /** Whole rows, in the order of the table's columns. */
  lookUp(id: number, look: LookUp): Promise<Row[]>;
  /** What to call the rows of a table with these keys. */
  names(id: number, table: number, key: number, show: number, values: string[]): Promise<[string, string | null][]>;
}

const engine: SqlApi = {
  open: (url, readOnly, database) => invoke("sql_open", { url, readOnly, database: database ?? null }),
  close: (id) => invoke("sql_close", { id }),
  setReadOnly: (id, on) => invoke("sql_set_read_only", { id, on }),
  run(id, sql, confirmed, on) {
    const onEvent = new Channel<Event>();
    onEvent.onmessage = on;
    return invoke("sql_run", { id, sql, confirmed, onEvent });
  },
  export(id, sql, format, name, on) {
    const onRows = new Channel<number>();
    onRows.onmessage = on;
    return invoke("sql_export", { id, wanted: { sql, format, name }, onRows });
  },
  stop: (id) => invoke("sql_stop", { id }),
  plan: (id, sql) => invoke("sql_plan", { id, sql }),
  schema: (id) => invoke("sql_schema", { id }),
  databases: (id) => invoke("sql_databases", { id }),
  tablesIn: (id, schema) => invoke("sql_tables_in", { id, schema }),
  lookUp: (id, look) => invoke("sql_look_up", { id, look }),
  names: (id, table, key, show, values) => invoke("sql_names", { id, table, key, show, values }),
};

export const sqlApi: SqlApi = usesMock ? mockSql() : engine;
