# NovaInsight

A desktop client for Redis, PostgreSQL and SQL Server. Redis has three screens: the keyspace map, Keys for viewing and editing, and Doctor for finding and fixing problems. PostgreSQL and SQL Server have Query, for running SQL and following foreign keys, and a Doctor of their own that only reads.

Tauri 2 with a Rust engine, React 19 and Tailwind 4. The look follows [nova-design](https://github.com/novapizza/nova-design); what differs is in [design/STYLEGUIDE.md](design/STYLEGUIDE.md).

## Run it

You need Rust and Node. The first Rust build takes a few minutes.

```bash
npm install
npm run dev        # the interface in a browser at localhost:1430, with made-up data. No Rust, no servers
npm run app        # the real desktop app
npm start          # the app with the test servers below, filled with data
npm stop           # close the app and stop the servers
```

## Test servers

Docker runs them. On Windows that is Docker inside WSL (`NOVA_WSL_DISTRO`, default `Ubuntu`), so Docker Desktop isn't needed. On a Mac, have Docker Desktop or OrbStack running. SQL Server only comes for Intel, so on Apple chips it runs emulated and starts slower.

```bash
npm run db:up        # start them and wait until they answer
npm run db:fill      # add only the sample data that is missing, the 5 million Redis keys too
npm run db:seed      # fill them with a sample shop, from scratch
npm run db:seed-big  # 5 million Redis keys, for speed work. Needs about 2 GB of memory
npm run db:status
npm run db:down      # stop, keep the PostgreSQL and SQL Server data. Redis starts empty
npm run db:wipe      # delete the servers and their data
```

| Server | Address | Sign in |
|---|---|---|
| Redis 8.2 | `redis://127.0.0.1:16379/0`, big one in `/1` | none |
| Redis 8.2, only TLS | `rediss://127.0.0.1:16380/0`, empty | none |
| PostgreSQL 17 | `127.0.0.1:15432`, database `shop` | `nova` / `nova-dev` |
| SQL Server 2022 Developer | `127.0.0.1,11433`, database `Billing` | `sa` / `Nova-dev-2026` |

PostgreSQL starts with `pg_stat_statements` loaded, and SQL Server's seed switches Query Store on for `Billing` and makes it keep every query. Both seeds leave a few things for Doctor to find. If your PostgreSQL is older than that setting, `npm run db:up` makes it again and keeps the data. For SQL Server, `npm run db:seed` is enough.

They listen on this machine only. `db:up` also makes a certificate authority and a server certificate in `dev/tls`, valid for a year and not in Git. PostgreSQL and SQL Server take encrypted and plain connections. To check the certificate, add `?sslrootcert=` with the full path of `dev/tls/ca.crt`, or `?serverCertificate=` with that of `dev/tls/server.crt` on SQL Server. SQL Server Developer edition is licensed for development and testing, not production.

## Saved connections

They're encrypted in `history.db` in the app's data folder, like history. A `connections.json` from an earlier version is moved there and deleted at the first start. Passwords are in the system's keychain (Credential Manager on Windows, Keychain on Mac, Secret Service on Linux). The interface can set a password but never read one back.

While you work on the app itself, `npm run app` also lists the connections in `dev/connections.local.json`, a file of your own that isn't in Git. Nothing has to be added in the app or kept in the keychain to get back to a server, whatever happens to your saved data:

```json
[
  { "name": "dev cache", "address": "rediss://app:password@cache.example:6379/0", "env": "Staging" },
  { "name": "dev orders", "address": "postgres://app:password@db.example:5432/shop?sslmode=require" }
]
```

- An address is what the connection dialog takes, with the password in it. The engine reads the file when the app starts and keeps the passwords to itself, like those from the keychain.
- `env` is `Local`, `Staging` or `Production`. Left out, it's `Production`, which opens read only.
- Saved queries and what you were writing go by the name, so renaming one starts it empty.
- The file is plain text, so keep passwords that matter out of it. A release build doesn't read it.

## Connection status

- Each connection in the list has a mark: a green dot when its server answered, a red warning sign when it didn't, a grey dot while it's being asked. Point at the connection for the server's version, how long it took and when, or for why it can't connect.
- A check connects, signs in, asks the server for its version and leaves again. It reads nothing of yours, and gives up after 10 seconds.
- Connections are checked when the app starts and when you save one. Never again by themselves: a wrong password tried over and over can lock an account. The arrows beside "Connections" check them all again.

## How editing works

- Edits wait until you press Write. All changes to a key go in one transaction, and only if nobody changed those rows since you opened them.
- Every write saves the old value first, so it can be undone or restored.
- History holds those saved values, plus every change seen while you watch a key (checked once a second, while the app is open). It keeps the newest 200 versions of each key.
- History is a SQLite file, `history.db`, in the app's data folder. Values are encrypted (XChaCha20-Poly1305) and key and server names are stored as keyed hashes. Times, row counts and value sizes stay readable.
- The encryption key is in the system's keychain, entry `history` of `NovaInsight`. If it's lost, the old file can't be read: the app keeps it as `history-locked-1.db` and starts a new one, without your connections and saved queries. Without a keychain, everything in it is kept in memory only.
- "Clear history" removes one key's versions.
- Production connections open read only. The engine enforces it, not just the interface. An address that isn't this computer counts as production unless you pick something else.
- Keys over 4 MB can be edited, but not watched, deleted or restored here.

## What Doctor does on Redis

- A check only reads. Up to 200,000 keys it measures every one, above that a sample, so a single huge key can be missed.
- It looks for keys that never expire but are unused for 30 days or have a throwaway name (`cache`, `session`, …), keys over 1 MB, commands slower than 10 ms in the last day's slow log, hot keys (LFU memory policies only), and failed saves, memory limits and fragmentation.
- The one fix it runs itself sets an expiry, and needs Redis 7. Redis deletes those keys when the time is up. Until then it can be undone, also after a restart: the fix is kept encrypted in `history.db`. Undo leaves expiries set by others alone.
- For everything else it shows the commands and advice.

## What Doctor does on PostgreSQL

- A check only reads, and only PostgreSQL's own catalogs and statistics, never your tables. It runs on a connection of its own that is read only, so it doesn't matter what the Query screen is doing. Each of its nine questions is stopped after 15 seconds, and one that waits two seconds for a lock gives up.
- It looks for what can stop the server: transaction IDs past a billion, connections 90% used, a sequence 75% through its numbers or its column's, a replication slot nobody reads that holds back over 1 GB, transactions open for over 5 minutes and sessions that wait over 30 seconds for a lock.
- Then for what there is to win: indexes nobody reads, indexes that exist twice, indexes left half built, foreign keys without an index on tables of 10,000 rows or more, tables where a fifth of the rows are dead, and queries that take over 100 ms on average, from `pg_stat_statements`.
- And for autovacuum that is switched off, for the server or for a table.
- An index only counts as unused when the statistics are at least 7 days old, and never on a replica, which counts only its own reads. An index that keeps values unique, or that a constraint needs, is never called unused.
- Sizes are the catalog's, as of the last vacuum or analyze. Small things are left out: an index under 1% of the database, with 1 MB as the least and 100 MB as the most it asks for.
- A check this user may not run, or that takes too long, is listed under "What this check can't tell" and the others go on. Without the `pg_read_all_stats` role a user sees only its own sessions and statements.
- It changes nothing. Each finding comes with the SQL and advice, and "Open in Query" puts that SQL in the editor without running it.

## What Doctor does on SQL Server

- The same screen, and the same rules: it only reads SQL Server's catalog and management views, never your tables, on a connection of its own. That connection reads uncommitted data, waits two seconds for a lock at most and is the one to lose a deadlock. Each of its ten questions is stopped after 15 seconds.
- It looks for what can stop the database: a log over 80% full that can't be cleared, with the server's reason why; a database that keeps its whole log and has had no log backup for a day; an identity column 75% through its type; and long transactions and waits for a lock, as on PostgreSQL. A session's transaction counts from when it began, also when the session sleeps.
- Then for what there is to win: indexes nobody reads, indexes that exist twice, foreign keys without an index on tables of 10,000 rows or more, up to five indexes SQL Server itself asks for (wanted by 100 queries or more, for half their cost or more), and queries that take over 100 ms on average, from Query Store over the last 24 hours.
- And for settings that hurt: a database that shrinks or closes itself, and foreign keys that are on but not trusted.
- How indexes are used is counted from the server's last start, so an index only counts as unused when that was at least 7 days ago, and never on a read-only secondary. The index a table is stored in is never listed.
- Log backups are looked up in `msdb`, and only once there has been a full backup: before that SQL Server clears the log itself. Azure SQL Database backs itself up and isn't asked.
- The log's size, sessions, index use and the indexes the server asks for need `VIEW SERVER STATE`, and Query Store needs `VIEW DATABASE STATE`. Without them those are listed under "What this check can't tell", and so are slow queries when Query Store is off. A user sees only the tables it has rights on, here as everywhere in SQL Server, so indexes and foreign keys of other tables are passed over without a word.
- Not checked: fragmentation, statistics that are out of date, and anything about the server as a whole, like memory or tempdb.

## Finding things

- Ctrl or ⌘ K searches the tables, keys, queries and commands of every connection. Words can come in any order, and also match the connection or schema.
- When you start typing, it connects read only to each connection to read its tables. They're kept until the app closes. Keys are searched on each Redis from two characters on, for about a second and a half, so on a big database the count ends in "+".
- Queries are those you saved, and the last 100 that worked, until the app closes. Picking one puts it in the editor without running it.
- On the map, a colour in the legend shows only the keys of that type, expiry or last use, such as those that never expire. Counts are the scan's estimates and sizes a share of each prefix's. Browse keys then lists only those keys, checking each one on the server.

## Limits

- Time: a query on PostgreSQL or SQL Server is stopped after a minute. Settings goes from 10 seconds to an hour, never to "no limit". The engine keeps the time, so SQL can't switch it off. It's in `settings.json` in the app's data folder.
- Stop, the time limit and the memory limit work alike: the server is asked to stop, again every second. If it hasn't after 10 seconds, the connection is closed, which rolls back an open transaction. The server may need longer to notice.
- Memory: results stop at 10,000 rows or 32 MB, counting 24 bytes for each cell. Values are cut at 64 KB. The drivers read a whole row before the engine sees it, so a query is also stopped when it makes the app grow by 256 MB. The list of tables stops at 20,000 tables or 200,000 columns, and the map at 100,000 prefixes.
- Each tab keeps the results of its last run. They're let go when the next one comes, when the tab closes, or when you open another connection or database. A table's tab holds 100 rows.

## How Query works

- The sidebar shows what the open connection holds as a tree under it: the server's databases, the schemas of the open one, their tables and views, and a table's columns. Each opens when you click it, and the app remembers what was open. A schema is listed whether or not it has tables. The arrow beside a table shows its columns, with the primary key and the foreign keys marked.
- The server's own schemas (`pg_catalog`, `information_schema`, `sys`) are read when you open them, not before, and stay out of Jump.
- Clicking a table shows its first 100 rows in a tab of its own, with the statement that read them above the rows. Nothing is written into the editor of the Query tab. The statement can be changed and run again right there, to look closer: Ctrl or ⌘ Enter runs it, and Explain shows how the server would run it. That tab only reads, so a statement that writes is refused. "Open in Query" puts the statement in the Query tab, which can write and hold a transaction. Jump opens a table the same way.
- There is one tab for whatever table you clicked last, its name in italics: the next table takes its place. Double-click the tab or the table to keep it, or change its statement, filter, sort or follow a value in it. A table that has a tab comes forward in it. The middle mouse button closes a tab.
- The tabs of tables run on a second connection that only reads, opened with the first table. So they don't wait for the statement that's running in the editor. On PostgreSQL they don't see what its open transaction changed. On SQL Server without snapshot isolation they wait for rows that an open transaction changed, your own too, until you press Stop or the time limit ends it.
- Clicking another database signs in to it first. Only when that works does the same connection open there, which closes the one that was open, with its tabs, so an open transaction asks first. A database that refuses says why under its name, and nothing else changes. The databases stay in the order of their names, the open one too, and the one you clicked stays under the pointer while it opens. Past the first 8, the list is folded until you unfold it, which it remembers for the connection. Your saved queries and Doctor follow you there. What you wrote in the Query tab doesn't: each database has its own. Jump knows the tables of the database the address names, and goes back to it.
- Results show as a grid or as raw text, one line per row. "Copy rows" copies all shown rows with tabs between the cells, for a spreadsheet.

- Exporting to CSV or JSON runs the query again and writes every row, whole, straight to the file, so size doesn't matter. The time limit applies. Because it runs twice, only queries that just read can be exported, also where edits are allowed. The file appears when it's complete. In CSV, NULL is nothing and empty text is `""`; text that a spreadsheet would run gets an apostrophe in front, unless you turn that off. In JSON, equal column names get a number.
- Ctrl or ⌘ Enter runs the statement at the cursor, or everything that's selected. A comment on lines of its own counts as part of the statement below it. Esc stops it. In the results, arrow keys move, Enter follows an underlined value and Ctrl or ⌘ C copies one.
- A query that only reads is ended when its result is full. Sorting and filtering work on the rows shown.
- Underlined values are primary and foreign keys. The trail looks rows up on a second connection that is always read only and gives up after 5 seconds, so on PostgreSQL it doesn't see what an open transaction changed. On SQL Server it reads uncommitted data, so that locks never make it wait.
- PostgreSQL: on a read-only connection every statement runs in a read-only transaction, so PostgreSQL itself refuses writes, also those inside functions. When edits are allowed on production, statements are tried read only first, and what writes needs a yes.
- SQL Server has no such transactions. There the engine reads the SQL, and only batches that are certain to just read (`SELECT`, `WITH`, `DECLARE`) run on a read-only connection. They're rolled back afterwards. Anything else counts as a write, also harmless procedures like `sp_who`.
- Both guard against mistakes. They don't replace a database user with fewer rights.
- Selected statements run one after the other, up to the first that goes wrong, which is marked in the editor. Those before it have run: put `begin` and `commit` around them if it's all or nothing. Every result gets a tab, with its number of rows. A run keeps up to 50 results, or 64 million characters. The time limit is for each statement.
- On production, the first statement that needs a yes shows what's left of the script, and the yes is for all of it. Statements before it only read, or began a transaction.
- Scripts for `psql` can hold lines like `\echo`, `\timing` or `\set ON_ERROR_STOP on`, which are passed over. Others, like `\c` or `\i`, would change what the script does. With one of those selected, nothing is run.
- SQL Server: `GO` on its own line ends a batch, and a selection runs one batch at a time, so `@@rowcount` and variables work. Without a selection the statement at the cursor runs, or the whole batch if it has variables or blocks. `GO 5` isn't supported. In a batch that only reads, end each statement with a semicolon: without them, one that returns more than 10,000 rows ends the batch.
- PostgreSQL's `COPY` and parameters like `$1` aren't supported.
- Ctrl or ⌘ S saves the selection, or the statement at the cursor, under a name. Saved queries belong to a connection, are listed above its tables, and are deleted with it. Up to 1,000 of 64 KB each. Saving under a name that's taken replaces that query.
- What you write in the Query tab is kept for each database of a connection, up to 1 MB for the connection, and is back the next time you open it. A statement names the tables of one database, so it doesn't follow you to another. What's changed in a table's tab isn't kept. It's written to disk within half a second.
- Both are encrypted in `history.db`, like history. Without a keychain they're only kept until the app closes.

## How Explain works

- Explain asks the server how it would run the selection, or the statement at the cursor, and draws the answer as a tree. Rows flow from right to left: a step takes the rows of the steps on its right. Nothing is run, so it needs no yes, also not for a `delete` on production.
- Each step shows its own cost as a part of the whole plan, without that of its inputs, and how many rows the server expects. A step that runs more than once, like the inner side of a loop, counts for all its runs. Steps with a fifth of the cost or more are coloured. Hover or focus a step for everything the server says about it.
- Above the tree is what often makes a statement slow: a whole table read for a few rows, a lookup for each row, a loop that runs very often, types that don't match, a sort or hash that went to disk. Pick one to see its step. These come from the server's numbers, which are estimates.
- SQL Server also says which index it misses. The index is shown as a statement to copy, never created. Weigh it first: every index slows down writes.
- PostgreSQL uses `explain (verbose, format json)`, one statement at a time. `verbose` adds the schema of each table and the columns each step gives. A statement with `$1` in it, as `pg_stat_statements` keeps them, is planned for any value. That needs PostgreSQL 16.
- SQL Server uses `set showplan_xml on` and plans a whole batch, one tree for each statement. The login needs the `SHOWPLAN` permission.
- The plan is asked on a connection of its own, so it doesn't see temporary tables, `set` options or the open transaction of the connection you run on. PostgreSQL gives up after 5 seconds, SQL Server after 30.
- Only expected plans for now, not what a statement really did. The reader already understands those (`explain analyze`, `set statistics xml`): it then compares expected and real rows.
- What to look for and the look of the tree come from NovaPad's plan preview.

## Addresses

The connection dialog says how safe an address is. "Host and user" builds the address from fields, with a box for TLS on Redis and one to skip the certificate check. Addresses with other settings, sockets or connection strings stay under "Address".

- Redis and Valkey: `redis://user@host:6379/0`, or `rediss://` for TLS. The engine tells them apart by what the server reports, and shows Valkey's own version rather than the Redis one it reports too. `#insecure` at the end encrypts without checking the certificate.
- PostgreSQL: `postgres://user@host:5432/database`. A server that isn't this computer needs a certificate your system trusts. `?sslmode=require` encrypts without checking it. This is stricter than `psql`.
- Redis and PostgreSQL: `?sslrootcert=` and a full path trusts the certificates in that file too, such as a cloud provider's. For Amazon RDS that is the region's bundle, for example `ap-southeast-1-bundle.pem`. PostgreSQL checks certificates the way `psql` does rather than with the system's own check, since macOS refuses the certificates RDS gives out: they have no extended key usage.
- SQL Server: `sqlserver://user@host:1433/database`, or a connection string like `Server=…;Database=…;User Id=…`, which is turned into an address. `?serverCertificate=` and a full path accepts exactly the certificate in that file, `?trustServerCertificate=true` skips the check, `?encrypt=strict` asks for TDS 8, `?instance=NAME` finds a named instance. Without a user it signs in with your Windows account. Entra ID isn't supported yet.

## Tests

```bash
npm test             # interface
npm run test:rust    # engine, no servers needed
npm run test:db      # engine against the test servers
npm run bench:map    # the map's speed targets, on the 5 million keys
```

`src/planSamples` holds real plans from the test servers, for the plan reader's tests and the made-up data.

## Installers

```bash
npm run installer              # for the system you're on, in target/release/bundle
npm run installer:linux        # .deb, .rpm and .AppImage from any computer with Docker, in target/linux
npm run installer:linux:smoke  # installs the .deb in a clean container, opens the app and saves two pictures of it
```

- Windows gets one `.exe` that installs for the current user, without administrator rights. macOS gets a `.dmg` for Intel and Apple silicon, from macOS 13.3. Linux needs glibc 2.35, so Ubuntu 22.04, Debian 12, Fedora 36 or newer, and a keyring such as GNOME Keyring or KWallet for passwords and history.
- A Mac app can only be built on a Mac. The `Installers` workflow in `.github/workflows` builds and tests on all three systems once the repository is on GitHub.
- Nothing is signed yet, so Windows and macOS warn before the first start.

## Layout

- `crates/engine`: talks to the databases. Knows nothing about the window.
- `src-tauri`: the window, and the commands the interface can call.
- `src`: the interface. The `api.ts`, `sqlApi.ts`, `connections.ts` and `checkup.ts` files choose between the engine and made-up data.
- `dev`, `scripts/db.mjs`: the test servers. `dev/linux`, `scripts/linux.mjs`: the Linux installers.
