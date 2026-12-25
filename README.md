# NovaInsight

A desktop client for Redis, PostgreSQL and SQL Server. Redis has three screens: the keyspace map, Keys for viewing and editing, and Doctor for finding and fixing problems. PostgreSQL and SQL Server have Query, for running SQL and following foreign keys.

Tauri 2 with a Rust engine, React 19 and Tailwind 4. The look follows [nova-design](https://github.com/novapizza/nova-design); what differs is in [design/STYLEGUIDE.md](design/STYLEGUIDE.md).

## Run it

You need Rust and Node. The first Rust build takes a few minutes.

```bash
npm install
npm run dev        # the interface in a browser at localhost:1430, with made-up data. No Rust, no servers
npm run app        # the real desktop app
```

## Test servers

Docker runs them. On Windows that is Docker inside WSL (`NOVA_WSL_DISTRO`, default `Ubuntu`), so Docker Desktop isn't needed.

```bash
npm run db:up        # start all three and wait until they answer
npm run db:seed      # fill them with a sample shop, from scratch
npm run db:seed-big  # 5 million Redis keys, for speed work. Needs about 2 GB of memory
npm run db:status
npm run db:down      # stop, keep the PostgreSQL and SQL Server data. Redis starts empty
npm run db:wipe      # delete the servers and their data
```

| Server | Address | Sign in |
|---|---|---|
| Redis 8.2 | `redis://127.0.0.1:16379/0`, big one in `/1` | none |
| PostgreSQL 17 | `127.0.0.1:15432`, database `shop` | `nova` / `nova-dev` |
| SQL Server 2022 Developer | `127.0.0.1,11433`, database `Billing` | `sa` / `Nova-dev-2026` |

They listen on this machine only. SQL Server Developer edition is licensed for development and testing, not production.

## Saved connections

They're in `connections.json` in the app's data folder, without passwords. Those are in the system's keychain (Credential Manager on Windows, Keychain on Mac, Secret Service on Linux). The interface can set a password but never read one back.

## How editing works

- Edits wait until you press Write. All changes to a key go in one transaction, and only if nobody changed those rows since you opened them.
- Every write saves the old value first, so it can be undone or restored.
- History holds those saved values, plus every change seen while you watch a key (checked once a second, while the app is open). It keeps the newest 200 versions of each key.
- History is a SQLite file, `history.db`, in the app's data folder. Values are encrypted (XChaCha20-Poly1305) and key and server names are stored as keyed hashes. Times, row counts and value sizes stay readable.
- The encryption key is in the system's keychain, entry `history` of `NovaInsight`. If it's lost, the old file can't be read: the app keeps it as `history-locked-1.db` and starts a new one. Without a keychain, history is kept in memory only.
- "Clear history" removes one key's versions.
- Production connections open read only. The engine enforces it, not just the interface. An address that isn't this computer counts as production unless you pick something else.
- Keys over 4 MB can be edited, but not watched, deleted or restored here.

## What Doctor does

- A check only reads. Up to 200,000 keys it measures every one, above that a sample, so a single huge key can be missed.
- It looks for keys that never expire but are unused for 30 days or have a throwaway name (`cache`, `session`, …), keys over 1 MB, commands slower than 10 ms in the last day's slow log, hot keys (LFU memory policies only), and failed saves, memory limits and fragmentation.
- The one fix it runs itself sets an expiry, and needs Redis 7. Redis deletes those keys when the time is up. Until then it can be undone, also after a restart: the fix is kept encrypted in `history.db`. Undo leaves expiries set by others alone.
- For everything else it shows the commands and advice.

## How Query works

- Ctrl or ⌘ Enter runs the selection, or the statement at the cursor, one at a time. Esc stops it. In the results, arrow keys move, Enter follows an underlined value and Ctrl or ⌘ C copies one.
- Results stop at 10,000 rows or 32 MB, and values at 64 KB. A query that only reads is ended there. Sorting and filtering work on the rows shown.
- Underlined values are primary and foreign keys. The trail looks rows up on a second connection that is always read only and gives up after 5 seconds, so on PostgreSQL it doesn't see what an open transaction changed. On SQL Server it reads uncommitted data, so that locks never make it wait.
- PostgreSQL: on a read-only connection every statement runs in a read-only transaction, so PostgreSQL itself refuses writes, also those inside functions. When edits are allowed on production, statements are tried read only first, and what writes needs a yes.
- SQL Server has no such transactions. There the engine reads the SQL, and only batches that are certain to just read (`SELECT`, `WITH`, `DECLARE`) run on a read-only connection. They're rolled back afterwards. Anything else counts as a write, also harmless procedures like `sp_who`.
- Both guard against mistakes. They don't replace a database user with fewer rights.
- SQL Server: `GO` on its own line ends a batch. A batch with variables or blocks runs as a whole. Of several results, the last one is shown.
- PostgreSQL's `COPY` and parameters like `$1` aren't supported.
- What you write is kept per connection until the app closes, not on disk.

## Addresses

- PostgreSQL: `postgres://user@host:5432/database`. A server that isn't this computer needs a certificate your system trusts. `?sslmode=require` encrypts without checking it. This is stricter than `psql`.
- SQL Server: `sqlserver://user@host:1433/database`, or a connection string like `Server=…;Database=…;User Id=…`, which is turned into an address. `?trustServerCertificate=true` skips the certificate check, `?encrypt=strict` asks for TDS 8, `?instance=NAME` finds a named instance. Without a user it signs in with your Windows account. Entra ID isn't supported yet.

## Tests

```bash
npm test             # interface
npm run test:rust    # engine, no servers needed
npm run test:db      # engine against the test servers
npm run bench:map    # the map's speed targets, on the 5 million keys
```

## Layout

- `crates/engine`: talks to the databases. Knows nothing about the window.
- `src-tauri`: the window, and the commands the interface can call.
- `src`: the interface. The `api.ts`, `sqlApi.ts`, `connections.ts` and `checkup.ts` files choose between the engine and made-up data.
- `dev`, `scripts/db.mjs`: the test servers.
