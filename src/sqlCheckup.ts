import { type Engine, usesMock } from "./api";
import { bars, type Job, start, type Tell, type Words } from "./checkup";
import { bytes, count, percent } from "./format";
import { ident, mainSchema, took } from "./sql";

/** A table, index or sequence. */
export interface Name {
  schema: string;
  name: string;
}

export interface Session {
  /** PostgreSQL's process id, or SQL Server's session id. */
  pid: number;
  user: string;
  app: string;
  /** In a transaction, and doing nothing. */
  idle: boolean;
  seconds: number;
  query: string;
}

export interface SlowQuery {
  query: string;
  calls: number;
  totalMs: number;
  meanMs: number;
  /** Of all the time the database spent on statements, 0 to 1. */
  share: number;
}

export type SqlFinding =
  | { kind: "wraparound"; database: string; age: number; limit: number }
  | { kind: "connectionsFull"; used: number; limit: number }
  | { kind: "sequenceEnding"; sequence: Name; column: { table: Name; column: string; type: string } | null; last: number; limit: number }
  | { kind: "idleSlot"; slot: string; bytes: number }
  | { kind: "longTransactions"; sessions: Session[] }
  | { kind: "blocked"; sessions: { pid: number; user: string; app: string; seconds: number; query: string; blocker: Session | null }[] }
  | { kind: "brokenIndex"; table: Name; index: string; bytes: number; definition: string }
  | { kind: "unusedIndex"; table: Name; index: string; bytes: number; since: number | null; definition: string }
  | { kind: "duplicateIndex"; table: Name; index: string; sameAs: string; bytes: number; definition: string }
  | { kind: "unindexedLink"; table: Name; columns: string[]; to: Name; rows: number }
  | { kind: "deadRows"; table: Name; live: number; dead: number; bytes: number; vacuumed: number | null }
  | { kind: "slow"; queries: SlowQuery[] }
  | { kind: "autovacuumOff"; everywhere: boolean; tables: Name[] }
  // Only SQL Server has these.
  | { kind: "logFull"; used: number; size: number; waits: string }
  | { kind: "noLogBackup"; hours: number | null }
  | { kind: "identityEnding"; table: Name; column: string; type: string; last: number; limit: number }
  /** The columns as SQL Server writes them: `[a], [b]`. */
  | { kind: "suggestedIndex"; table: Name; equality: string; inequality: string; included: string; uses: number; impact: number }
  | { kind: "autoShrink" }
  | { kind: "autoClose" }
  | { kind: "untrustedLinks"; links: { table: Name; name: string }[] };

export interface SqlCheckup {
  at: number;
  server: string;
  version: string;
  /** The whole database, on disk. */
  bytes: number;
  findings: SqlFinding[];
  missing: string[];
}

interface SqlDoctorApi {
  /** Checks on a connection of its own, in `database` when it's another than the
   *  address names. Null when it was stopped. */
  checkUp(url: string, database: string | null, tell: Tell): Job<SqlCheckup | null>;
}

const engine: SqlDoctorApi = { checkUp: (url, database, tell) => start("sql_check_up", { url, database }, tell) };

const DAY = 86_400_000;

function mock(): SqlDoctorApi {
  const orders = { schema: "public", name: "orders" };
  const postgres = (): SqlCheckup => ({
    at: Date.now(),
    server: "PostgreSQL",
    version: "17.2",
    bytes: 41e9,
    missing: [],
    findings: [
      { kind: "sequenceEnding", sequence: { schema: "public", name: "order_events_id_seq" }, column: { table: { schema: "public", name: "order_events" }, column: "id", type: "integer" }, last: 1_932_000_000, limit: 2_147_483_647 },
      { kind: "longTransactions", sessions: [{ pid: 48211, user: "reports", app: "metabase", idle: true, seconds: 15_300, query: "select status, count(*) from orders group by 1" }, { pid: 51877, user: "shop", app: "checkout-api", idle: false, seconds: 410, query: "update orders set status = $1 where id = $2" }] },
      { kind: "unusedIndex", table: orders, index: "orders_placed_at_status_idx", bytes: 1.4e9, since: Date.now() - 96 * DAY, definition: "CREATE INDEX orders_placed_at_status_idx ON public.orders USING btree (placed_at, status)" },
      { kind: "duplicateIndex", table: orders, index: "orders_customer_id_idx", sameAs: "orders_by_customer", bytes: 610e6, definition: "CREATE INDEX orders_customer_id_idx ON public.orders USING btree (customer_id)" },
      { kind: "brokenIndex", table: { schema: "public", name: "order_items" }, index: "order_items_sku_key", bytes: 88e6, definition: "CREATE UNIQUE INDEX order_items_sku_key ON public.order_items USING btree (sku)" },
      { kind: "unindexedLink", table: { schema: "public", name: "shipments" }, columns: ["order_id"], to: orders, rows: 9_400_000 },
      { kind: "deadRows", table: { schema: "public", name: "carts" }, live: 1_200_000, dead: 2_900_000, bytes: 3.1e9, vacuumed: Date.now() - 41 * DAY },
      { kind: "slow", queries: [{ query: "select o.*, c.name from orders o join customers c on c.id = o.customer_id where o.status = $1 order by o.placed_at desc limit $2", calls: 184_000, totalMs: 61_500_000, meanMs: 334, share: 0.46 }, { query: "select count(*) from order_items where product_id = $1", calls: 22_000, totalMs: 9_100_000, meanMs: 413, share: 0.07 }] },
      { kind: "autovacuumOff", everywhere: false, tables: [{ schema: "import", name: "staging_rows" }] },
    ],
  });
  const invoices = { schema: "dbo", name: "invoices" };
  const sqlServer = (): SqlCheckup => ({
    at: Date.now(),
    server: "SQL Server",
    version: "2022",
    bytes: 96e9,
    missing: ["This server started less than 7 days ago, which is too short to say an index is unused."],
    findings: [
      { kind: "logFull", used: 37e9, size: 40e9, waits: "ACTIVE_TRANSACTION" },
      { kind: "noLogBackup", hours: 212 },
      { kind: "identityEnding", table: { schema: "dbo", name: "invoice_lines" }, column: "id", type: "int", last: 1_871_000_000, limit: 2_147_483_647 },
      { kind: "blocked", sessions: [{ pid: 71, user: "billing_app", app: "invoicing", seconds: 190, query: "update dbo.invoices set status = @p1 where id = @p2", blocker: { pid: 58, user: "finance", app: "Microsoft SQL Server Management Studio", idle: true, seconds: 2400, query: "select * from dbo.invoices where customer_id = 4821" } }] },
      { kind: "duplicateIndex", table: invoices, index: "ix_invoices_customer", sameAs: "ix_invoices_by_customer", bytes: 2.2e9, definition: "create index [ix_invoices_customer] on [dbo].[invoices] ([customer_id])" },
      { kind: "unindexedLink", table: { schema: "dbo", name: "payments" }, columns: ["invoice_id"], to: invoices, rows: 31_000_000 },
      { kind: "suggestedIndex", table: invoices, equality: "[status]", inequality: "[due_on]", included: "[customer_id], [total]", uses: 48_000, impact: 93 },
      { kind: "slow", queries: [{ query: "select i.*, c.name from dbo.invoices i join dbo.customers c on c.id = i.customer_id where i.status = @status order by i.due_on", calls: 96_000, totalMs: 40_300_000, meanMs: 420, share: 0.38 }] },
      { kind: "autoShrink" },
      { kind: "untrustedLinks", links: [{ table: { schema: "dbo", name: "payments" }, name: "FK_payments_invoices" }, { table: { schema: "dbo", name: "invoice_lines" }, name: "FK_lines_products" }] },
    ],
  });
  return {
    checkUp(url, _database, tell) {
      let stop = false;
      const result = (async () => {
        const total = url.includes("billing") ? 10 : 9;
        for (let i = 1; i <= total; i++) {
          await new Promise((r) => setTimeout(r, 120));
          if (stop) return null;
          tell({ done: i, total, changed: 0 });
        }
        return url.includes("billing") ? sqlServer() : postgres();
      })();
      return { result, stop: () => void (stop = true) };
    },
  };
}

export const sqlDoctorApi = usesMock ? mock() : engine;

/** A name as SQL takes it, with its schema unless that's the usual one. */
export const full = (n: Name, engine: Engine = "postgres") => (n.schema === mainSchema(engine) ? ident(n.name, engine) : `${ident(n.schema, engine)}.${ident(n.name, engine)}`);
const text = (value: string) => `'${value.replaceAll("'", "''")}'`;
/** On one line and cut, so it fits a row, and so it can stand in a comment without ending it. */
export function oneLine(sql: string, most = 120): string {
  const flat = sql.replace(/[\s\p{C}\p{Zl}\p{Zp}]+/gu, " ").trim();
  return flat.length > most ? `${flat.slice(0, most - 1)}…` : flat;
}

export function lasted(seconds: number): string {
  if (seconds >= 2 * 86_400) return `${Math.round(seconds / 86_400)} days`;
  if (seconds >= 2 * 3600) return `${Math.round(seconds / 3600)} hours`;
  if (seconds >= 120) return `${Math.round(seconds / 60)} min`;
  return `${Math.round(seconds)} s`;
}
const span = (ms: number) => (ms >= 120_000 ? lasted(ms / 1000) : took(ms));
const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });
const billions = (n: number) => `${(n / 1e9).toFixed(1)} billion`;
/** Short enough for the end of a bar. */
const short = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(2)}B` : count(n));
const whole = (n: number) => Math.round(n).toLocaleString("en-US");
const a = (type: string) => `${/^[aeiou]/i.test(type) ? "an" : "a"} ${type}`;
/** SQL Server wants a name for every index. Made of the table and columns, as its own tools do. */
const indexName = (table: string, columns: string[]) => ident(`IX_${[table, ...columns].join("_").replace(/\W+/g, "_")}`.slice(0, 100), "sqlserver");

/** Why SQL Server can't clear its log, for the reasons seen most. The key is the server's word. */
const LOG_WAITS: Record<string, [why: string, advice: string]> = {
  LOG_BACKUP: ["it keeps everything until a log backup, and none has taken this part yet", "Back up the log, and do it on a schedule. If you never restore to a point in time, switch the database to the simple recovery model instead."],
  ACTIVE_TRANSACTION: ["a transaction that began long ago is still open", "Find the oldest open transaction with DBCC OPENTRAN and have it finished or ended."],
  REPLICATION: ["replication or change data capture hasn’t read this part yet", "See why the log reader is behind or stopped. If nothing uses replication or change data capture any more, switch it off."],
  AVAILABILITY_REPLICA: ["a replica hasn’t received this part yet", "See why the replica is behind or cut off. Until it catches up or is removed, the log keeps growing."],
  ACTIVE_BACKUP_OR_RESTORE: ["a backup or restore is running", "Wait for the backup to finish. If one has run for much longer than usual, look at where it writes to."],
};

/** Space in indexes that do no work. The user decides whether it's really to spare. */
export const spare = (findings: SqlFinding[]) => findings.reduce((sum, f) => sum + (f.kind === "unusedIndex" || f.kind === "duplicateIndex" || f.kind === "brokenIndex" ? f.bytes : 0), 0);

export function sqlWords(f: SqlFinding, engine: Engine = "postgres"): Words {
  const none = { bars: null, commands: "", advice: "" };
  const ms = engine === "sqlserver";
  const server = ms ? "SQL Server" : "PostgreSQL";
  const id = (name: string) => ident(name, engine);
  const named = (n: Name) => full(n, engine);
  /** What the server calls the number of a session. */
  const no = ms ? "session" : "pid";
  const who = (s: { pid: number; user: string; app: string }) => [`${no} ${s.pid}`, s.user, s.app].filter(Boolean).join(", ");
  const said = (s: { pid: number; query: string }, note = "") => `-- ${no} ${s.pid}${note}: ${oneLine(s.query) || "no statement yet"}`;
  switch (f.kind) {
    case "wraparound":
      return {
        title: "Transaction IDs are running out",
        target: f.database,
        cost: percent(f.age, f.limit),
        why: `PostgreSQL numbers its transactions and has about ${billions(f.limit)} numbers to go around. ${f.database} has used ${billions(f.age)} since its oldest rows were last frozen. Close to the end, the server refuses every write until a vacuum has caught up.`,
        bars: bars("Transaction IDs", [["Used", f.age, short(f.age)], ["Limit", f.limit, short(f.limit)]]),
        commands: "select datname, age(datfrozenxid) from pg_database order by 2 desc;\nselect relnamespace::regnamespace, relname, age(relfrozenxid) from pg_class where relkind in ('r', 'm', 't') order by 3 desc limit 20;\nvacuum (freeze, verbose) <table>;",
        advice: "Autovacuum normally keeps this far from the limit. Look for what holds it back: a transaction left open, a replication slot nobody reads, or a prepared transaction. Then vacuum the oldest tables.",
      };
    case "connectionsFull":
      return {
        title: "Connections are almost used up",
        target: "max_connections",
        cost: percent(f.used, f.limit),
        why: `This server takes ${whole(f.limit)} connections and ${whole(f.used)} are open. At the limit it turns new ones away, your apps included.`,
        bars: bars("Connections", [["Open", f.used, whole(f.used)], ["Limit", f.limit, whole(f.limit)]]),
        commands: "select usename, application_name, state, count(*) from pg_stat_activity where backend_type = 'client backend' group by 1, 2, 3 order by 4 desc;",
        advice: "See who holds them. Apps that open many at once should share a few through a pool, such as PgBouncer.",
      };
    case "sequenceEnding": {
      const [sequence, c] = [named(f.sequence), f.column];
      const widen = c && c.type !== "bigint";
      return {
        title: "A sequence is running out",
        target: sequence,
        cost: percent(f.last, f.limit),
        why: c ? `It numbers ${named(c.table)}.${id(c.column)}, which is ${a(c.type)} and so ends at ${whole(f.limit)}. It’s at ${whole(f.last)}. Past the end, every insert fails.` : `It ends at ${whole(f.limit)} and is at ${whole(f.last)}. Past the end, every insert that takes a number from it fails.`,
        bars: bars("Numbers", [["Used", f.last, short(f.last)], ["Limit", f.limit, short(f.limit)]]),
        commands: widen ? `alter table ${named(c.table)} alter column ${id(c.column)} type bigint;\nalter sequence ${sequence} as bigint;` : `select last_value, max_value from pg_sequences where schemaname = ${text(f.sequence.schema)} and sequencename = ${text(f.sequence.name)};\nalter sequence ${sequence} no maxvalue;`,
        advice: widen
          ? "Changing the column to bigint rewrites the whole table and keeps everyone out meanwhile. On a big table, add a new bigint column, fill it in batches and swap the two. Columns of other tables that point at this one need the same."
          : "Raise its end, if whatever stores these numbers has room for bigger ones.",
      };
    }
    case "identityEnding": {
      const table = named(f.table);
      return {
        title: "An identity column is running out",
        target: `${table}.${id(f.column)}`,
        cost: percent(f.last, f.limit),
        why: `It’s ${a(f.type)}, which ends at ${whole(f.limit)}, and the last number given out is ${whole(f.last)}. Past the end, every insert fails.`,
        bars: bars("Numbers", [["Used", f.last, short(f.last)], ["Limit", f.limit, short(f.limit)]]),
        commands: `select ident_current(${text(table)}) as last_number;\nalter table ${table} alter column ${id(f.column)} bigint not null;`,
        advice: "Changing the type rewrites the table and keeps everyone out meanwhile, and a primary key on the column has to be dropped and made again around it. On a big table, add a new bigint column, fill it in batches and swap the two. Columns of other tables that point at this one need the same.",
      };
    }
    case "idleSlot":
      return {
        ...none,
        title: "A replication slot nobody reads holds back the log",
        target: f.slot,
        cost: bytes(f.bytes),
        why: `Nothing is connected to this slot, so PostgreSQL keeps every change made since it stopped reading: ${bytes(f.bytes)} so far. That grows until the disk is full, and then the server stops.`,
        commands: `select slot_name, slot_type, active, restart_lsn, wal_status from pg_replication_slots;\nselect pg_drop_replication_slot(${text(f.slot)});`,
        advice: "Start whatever read from it again, or drop the slot if nothing will. A dropped slot can’t be brought back: its reader has to start over.",
      };
    case "logFull": {
      const [why, advice] = LOG_WAITS[f.waits] ?? [`it waits for ${f.waits.toLowerCase().replaceAll("_", " ")}`, "See what it waits for and deal with that first. A bigger log only buys time."];
      return {
        title: "The transaction log is filling up",
        target: "Transaction log",
        cost: percent(f.used, f.size),
        why: `${bytes(f.used)} of its ${bytes(f.size)} are in use, and SQL Server can’t clear it: ${why}. Once the log is full and can’t grow, every write fails.`,
        bars: bars("Log", [["In use", f.used, bytes(f.used)], ["Size", f.size, bytes(f.size)]]),
        commands: "select name, recovery_model_desc, log_reuse_wait_desc from sys.databases where database_id = db_id();\ndbcc sqlperf(logspace);\ndbcc opentran;",
        advice,
      };
    }
    case "noLogBackup":
      return {
        ...none,
        title: f.hours === null ? "The log is never backed up" : "The log hasn’t been backed up for long",
        target: "Log backup",
        cost: f.hours === null ? "Never" : lasted(f.hours * 3600),
        why: `This database keeps every change in its log until a log backup takes it over, which is what the full recovery model means. ${f.hours === null ? "No log backup was ever made" : `The last one was ${lasted(f.hours * 3600)} ago`}, so the log only grows, and a restore can bring back nothing newer than the last backup.`,
        commands: "select top (5) type, backup_finish_date from msdb.dbo.backupset where database_name = db_name() order by backup_finish_date desc;\nbackup log <database> to disk = '<file>';\n-- Or, if you never restore to a point in time:\nalter database current set recovery simple;",
        advice: "Back up the log on a schedule, every few minutes on a busy database. If you never need to restore to a point in time, the simple recovery model does without.",
      };
    case "longTransactions": {
      const worst = f.sessions[0];
      return {
        title: f.sessions.length === 1 ? "A transaction has been open for long" : `${f.sessions.length} transactions have been open for long`,
        target: who(worst),
        cost: lasted(worst.seconds),
        why: `${ms ? "As long as a transaction is open, the locks it took stay and the log can’t be cleared past where it began." : "As long as a transaction is open, vacuum can’t clear away rows that were changed after it began, and the locks it took stay."} The oldest has been ${worst.idle ? "doing nothing" : "running"} for ${lasted(worst.seconds)}.`,
        bars: bars("Open for", f.sessions.map((s) => [who(s), s.seconds, lasted(s.seconds)])),
        commands: `${f.sessions.map((s) => said(s, s.idle ? ", doing nothing" : "")).join("\n")}\n${ms ? `kill ${worst.pid};` : `select pg_terminate_backend(${worst.pid});`}`,
        advice: "Find the app that left it open and make it commit sooner. Ending the session rolls back what its transaction did.",
      };
    }
    case "blocked": {
      const worst = f.sessions[0];
      const by = worst.blocker;
      const one = f.sessions.length === 1;
      const look = ms ? "select session_id, blocking_session_id, wait_type, wait_time, last_wait_type from sys.dm_exec_requests where blocking_session_id <> 0;" : "select pid, pg_blocking_pids(pid) as blocked_by, wait_event, left(query, 80) from pg_stat_activity where wait_event_type = 'Lock';";
      const end = by ? `${said(by)}\n${ms ? `kill ${by.pid};` : `select pg_cancel_backend(${by.pid});`}` : ms ? "select session_id, login_name, status, open_transaction_count from sys.dm_exec_sessions where open_transaction_count > 0;" : "select gid, prepared, owner from pg_prepared_xacts;";
      return {
        title: one ? "A session waits for a lock" : `${f.sessions.length} sessions wait for a lock`,
        target: by ? `${no} ${worst.pid} waits for ${no} ${by.pid}` : `${no} ${worst.pid}`,
        cost: lasted(worst.seconds),
        why: `${one ? "It can’t" : "They can’t"} go on until another session lets go of a lock. ${by ? `The one in the way, ${no} ${by.pid}, ${by.idle ? "is in a transaction and doing nothing" : "is still running"}.` : ms ? "What’s in the way isn’t a session that works in this database." : "What’s in the way isn’t a session of this database. It may be a prepared transaction."} ${ms ? "Times are how long each has waited." : "Times count from when each waiting statement began."}`,
        bars: bars("Waiting", f.sessions.map((s) => [s.blocker ? `${no} ${s.pid}, behind ${s.blocker.pid}` : `${no} ${s.pid}`, s.seconds, lasted(s.seconds)])),
        commands: `${look}\n${end}`,
        advice: ms
          ? "Look at what the session in the way is doing. KILL ends it and rolls its transaction back, which can take as long as the work it undoes."
          : "Look at what the session in the way is doing. Cancelling its statement is enough while it runs. One that does nothing has to be ended with pg_terminate_backend, which rolls its transaction back.",
      };
    }
    case "brokenIndex": {
      const index = named({ schema: f.table.schema, name: f.index });
      return {
        ...none,
        title: "An index was left half built",
        target: index,
        // One that failed before anything was written takes no space yet.
        cost: f.bytes > 0 ? bytes(f.bytes) : "Never read",
        why: `Building it failed or was stopped. PostgreSQL never reads it, but still writes to it with every change to ${named(f.table)}.`,
        commands: `-- ${oneLine(f.definition, 400)}\ndrop index concurrently ${index};\n-- Or build it again where it is:\nreindex index concurrently ${index};`,
        advice: "Drop it, or build it again. A unique index may have failed because the values aren’t unique: look for the doubles first.",
      };
    }
    case "unusedIndex": {
      const table = named(f.table);
      // PostgreSQL names an index by its schema, SQL Server by its table.
      const index = ms ? `${id(f.index)} on ${table}` : named({ schema: f.table.schema, name: f.index });
      const since = ms
        ? f.since === null ? "since this server last started" : `since ${day(f.since)}, when this server last started`
        : f.since === null ? "for as long as this database has kept statistics" : `since ${day(f.since)}, when this database’s statistics began`;
      return {
        ...none,
        title: "An index nobody reads",
        target: ms ? `${table}.${id(f.index)}` : index,
        cost: bytes(f.bytes),
        why: `No query has used it ${since}. Every insert and update on ${table} still writes to it.`,
        commands: ms
          ? `select user_seeks, user_scans, user_lookups, user_updates from sys.dm_db_index_usage_stats where database_id = db_id() and object_id = object_id(${text(table)}) and index_id = indexproperty(object_id(${text(table)}), ${text(f.index)}, 'IndexID');\ndrop index ${index};\n-- To bring it back:\n-- ${oneLine(f.definition, 400)};`
          : `select idx_scan from pg_stat_user_indexes where indexrelid = ${text(index)}::regclass;\ndrop index concurrently ${index};\n-- To bring it back:\n-- ${oneLine(f.definition, 400)};`,
        advice: ms
          ? "The count starts over each time the server restarts, so make sure it has been up through whatever runs rarely, like a month’s end. A readable secondary counts its own reads."
          : "Each server counts its own reads, so check the replicas too, and whether it’s kept for a job that runs a few times a year. An index made a few days ago shows up here as well.",
      };
    }
    case "duplicateIndex": {
      const table = named(f.table);
      const index = ms ? `${id(f.index)} on ${table}` : named({ schema: f.table.schema, name: f.index });
      return {
        ...none,
        title: "Two indexes do the same work",
        target: ms ? `${table}.${id(f.index)}` : index,
        cost: bytes(f.bytes),
        why: `It covers the same columns of ${table}, in the same way, as ${id(f.sameAs)}. ${server} keeps both up to date and needs only one.`,
        commands: `-- ${oneLine(f.definition, 400)}\ndrop index ${ms ? "" : "concurrently "}${index};`,
        advice: `No constraint depends on this one, so it’s the one to drop. Queries go on with ${id(f.sameAs)}.${ms ? " If a query names this index in a hint, change the hint first." : ""}`,
      };
    }
    case "unindexedLink": {
      const [table, to, columns] = [named(f.table), named(f.to), f.columns.map((c) => id(c)).join(", ")];
      return {
        ...none,
        title: "A foreign key has no index",
        target: `${table} (${columns})`,
        cost: `${count(f.rows)} rows`,
        why: `${table} points at ${to} through ${columns}, but no index starts with ${f.columns.length === 1 ? "that column" : "those columns"}. Deleting a row of ${to}, or changing its key, makes ${server} read all ${count(f.rows)} rows of ${table} to see what points at it. Joins between the two are slow for the same reason.`,
        commands: ms ? `create index ${indexName(f.table.name, f.columns)} on ${table} (${columns});` : `create index concurrently on ${table} (${columns});`,
        advice: ms
          ? "Building an index keeps writers out of the table, unless you add WITH (ONLINE = ON), which takes Enterprise edition or Azure SQL. If rows of the other table are never deleted and the two are never joined, you can do without."
          : "Built CONCURRENTLY, an index doesn’t keep writers out, but it takes longer and can’t run inside a transaction. If rows of the other table are never deleted and the two are never joined, you can do without.",
      };
    }
    case "suggestedIndex": {
      const table = named(f.table);
      const keys = [f.equality, f.inequality].filter(Boolean).join(", ");
      const plain = (columns: string) => columns.split(",").map((c) => c.trim().replace(/^\[|\]$/g, ""));
      return {
        ...none,
        title: "SQL Server asks for an index",
        target: `${table} (${keys})`,
        cost: `${count(f.uses)} queries`,
        why: `${count(f.uses)} queries since the server started would have used an index on ${keys}${f.included ? `, with ${f.included} kept in it` : ""}. SQL Server reckons they’d cost ${Math.round(f.impact)}% less with it.`,
        commands: `create index ${indexName(f.table.name, plain(keys))} on ${table} (${keys})${f.included ? ` include (${f.included})` : ""};`,
        advice: "The server makes these suggestions one query at a time. They overlap, they don’t count what an index costs on every write, and the order of the columns is nobody’s choice. Hold it against the indexes the table already has before you make it.",
      };
    }
    case "deadRows": {
      const table = named(f.table);
      return {
        title: "Dead rows pile up",
        target: table,
        cost: `${percent(f.dead, f.live + f.dead)} dead`,
        why: `Updates and deletes leave the old version of a row behind until a vacuum removes it. ${count(f.dead)} of them sit in this table next to ${count(f.live)} live rows, and every scan reads past them. ${f.vacuumed === null ? "It has never been vacuumed." : `It was last vacuumed on ${day(f.vacuumed)}.`}`,
        bars: bars("Rows", [["Live", f.live, count(f.live)], ["Dead", f.dead, count(f.dead)]]),
        commands: `select n_live_tup, n_dead_tup, last_vacuum, last_autovacuum from pg_stat_user_tables where relid = ${text(table)}::regclass;\nvacuum (verbose) ${table};`,
        advice: "A vacuum that runs but leaves them means something still needs those rows: a transaction left open, or a replication slot nobody reads. If autovacuum just comes too rarely, lower autovacuum_vacuum_scale_factor for this table.",
      };
    }
    case "slow": {
      const worst = f.queries[0];
      const one = f.queries.length === 1;
      const share = percent(f.queries.reduce((sum, q) => sum + q.share, 0), 1);
      return {
        title: one ? "One slow query takes much of the time" : "A few slow queries take much of the time",
        target: oneLine(worst.query),
        cost: `${took(worst.meanMs)} each`,
        why: `${ms ? "From Query Store, over the last 24 hours." : "From pg_stat_statements, which counts every statement since it was last reset."} ${one ? "This one takes" : "Each of these takes"} over 100 ms on average, and ${one ? "it is" : "together they are"} ${share} of all the time this database spent on statements${ms ? " in that day" : ""}.`,
        bars: bars("Time in total", f.queries.map((q) => [`${count(q.calls)}× ${oneLine(q.query, 60)}`, q.totalMs, span(q.totalMs)])),
        commands: f.queries.map((q) => `-- ${count(q.calls)} calls, ${took(q.meanMs)} each\n${q.query.trim().replace(/;$/, "")};`).join("\n\n"),
        advice: ms
          ? "Look the slowest up in Query Store to see its plan, or run it with SET STATISTICS IO, TIME ON in front. Reading a whole big table usually means an index is missing."
          : "Put real values where it says $1, $2, and run it with EXPLAIN (ANALYZE, BUFFERS) in front to see where the time goes. With ANALYZE the statement really runs, so leave that out for one that writes. Reading a whole big table usually means an index is missing.",
      };
    }
    case "autovacuumOff": {
      const tables = f.tables.map((t) => `alter table ${named(t)} reset (autovacuum_enabled);`).join("\n");
      return {
        ...none,
        title: f.everywhere ? "Autovacuum is switched off" : f.tables.length === 1 ? "Autovacuum is off for a table" : `Autovacuum is off for ${f.tables.length} tables`,
        target: f.everywhere ? "autovacuum" : f.tables.map(named).join(", "),
        cost: "Off",
        why: "Nothing clears away the old row versions that updates and deletes leave behind, so tables only grow, and nothing keeps the transaction IDs from running out.",
        commands: [f.everywhere ? "show autovacuum;\nshow track_counts;\nalter system set autovacuum = on;\nalter system set track_counts = on;\nselect pg_reload_conf();" : "", tables].filter(Boolean).join("\n"),
        advice: "Switch it back on, unless something else vacuums these tables on a schedule.",
      };
    }
    case "autoShrink":
      return {
        ...none,
        title: "The database shrinks itself",
        target: "AUTO_SHRINK",
        cost: "On",
        why: "Every half hour or so, SQL Server gives the free space in the files back to the disk, and the next write has to ask for it again. Shrinking also scatters the indexes, which slows reading.",
        commands: "alter database current set auto_shrink off;",
        advice: "Switch it off. Shrink by hand, once, after deleting a lot for good.",
      };
    case "autoClose":
      return {
        ...none,
        title: "The database closes when nobody uses it",
        target: "AUTO_CLOSE",
        cost: "On",
        why: "When the last connection leaves, SQL Server shuts the database and forgets what it had in memory, the plans of its queries included. Whoever connects next waits while it opens again.",
        commands: "alter database current set auto_close off;",
        advice: "Switch it off, unless this database is hardly ever used.",
      };
    case "untrustedLinks": {
      const one = f.links.length === 1;
      return {
        ...none,
        title: one ? "A foreign key isn’t trusted" : `${f.links.length} foreign keys aren’t trusted`,
        target: f.links.map((l) => `${named(l.table)}.${id(l.name)}`).join(", "),
        cost: "Unchecked",
        why: `${one ? "It was" : "They were"} switched off and on again, or made WITH NOCHECK, and nobody checked the rows that were already there. Some may point at nothing, and SQL Server can’t use ${one ? "it" : "them"} to leave a join out of a plan.`,
        commands: f.links.map((l) => `alter table ${named(l.table)} with check check constraint ${id(l.name)};`).join("\n"),
        advice: "Checking reads the whole table. If it fails, rows point at nothing: find those first and decide what becomes of them.",
      };
    }
  }
}
