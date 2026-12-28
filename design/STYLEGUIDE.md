# NovaInsight style guide

Follows the [Nova style guide](https://github.com/novapizza/nova-design/blob/main/STYLEGUIDE.md). This file holds only what is NovaInsight's own.

## Extra colour roles

Values are in `src/index.css`. The user's data brings the colour, so these appear on data only.

- `kind-*`: one per Redis type (string, hash, JSON, set, sorted set, list, stream, other).
- `scale-1` to `scale-4`: more or less of one thing, such as time left or last use.
- `scale-alert`: keys that never expire.
- `on-kind`: text on any of these.
- `code-string`, `code-number`: strings and numbers in the SQL editor. Keywords are bold, not coloured.

## Words

- Prefix: the shared start of key names (`cache:page`). Never "namespace" or "folder".
- Map: the view of prefixes by size. Scan: reading a database to draw it.
- Write: send edits to Redis. Never "save", which is what History does.
- Version: one saved state of a key. Restore: put a whole version back. Undo: reverse the last write only.
- Watch: record a key's changes while the app is open.
- Read only and Allow edits: the two states of a production connection. The button names the state, the dialog names the action.
- Check: Doctor reading a database. Finding: one thing it noticed. Fix: what Doctor changes itself.
- Unused: nobody read or wrote the key for 30 days. Never promise that memory "can be freed safely": only the user knows.
- Keychain: the system's store for secrets, whatever each system calls it.
- Run: send a statement to the database. On SQL Server, a batch: say "statement" to the user anyway. Trail: the rows walked through, one card each. Follow: go from a value to the row it points at.
- Jump: find something by name and open it. Raw: a result as plain text. Limit: where the app stops a query by itself.
- Explain: ask how the server would run a statement, without running it. Plan: its answer. Step: one operation of a plan, named as the server names it. Never "node" or "operator". Expected: the server's own estimate, never "estimated rows".
- Encrypted and checked are two things. Always say both.

## Edits

- An unsaved value has a `warning-text` border and says what it was.
- Writes to production always show each change, or the SQL statement, in a dialog first.

## Links in data

- A value that leads to a row is underlined. Nothing else is.
- Beside a foreign key stands the name of the row it points at, in `fg-secondary`.

## Sign-off

"Go on, look inside" (draft).

## Differs from Nova

| What | Nova says | NovaInsight | Why |
|---|---|---|---|
| Keys, values and SQL | Manrope only | JetBrains Mono | Spaces, dashes and look-alike letters matter in them |
| Title bar | Tools in the window's title bar | The system's own title bar, with Nova's top bar under it | Not built yet |
| Logo and app icon | Made by the nova-design icons pipeline | Drafts | Waiting for the real mark |
