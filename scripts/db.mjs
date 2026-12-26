// Local test servers: node scripts/db.mjs start | stop | up | fill | seed | seed-big | status | down | wipe
// `start` and `stop` also open and close the app.
// On Windows, Docker runs inside WSL (NOVA_WSL_DISTRO, default Ubuntu). Elsewhere it's called directly.
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { connect } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const win = process.platform === "win32";
const distro = process.env.NOVA_WSL_DISTRO ?? "Ubuntu";
const compose = ["compose", "-f", "dev/compose.yml"];

const docker = (args) => (win ? ["wsl", ["-d", distro, "--cd", root, "--exec", "docker", ...args]] : ["docker", args]);

function run(cmd, args, input) {
  return new Promise((ok, fail) => {
    const p = spawn(cmd, args, { cwd: root, stdio: [input ? "pipe" : "ignore", "inherit", "inherit"] });
    if (input) p.stdin.end(input);
    p.on("error", fail);
    p.on("exit", (code) => (code === 0 ? ok() : fail(new Error(`${cmd} exited with ${code}`))));
  });
}
const dc = (args, input) => run(...docker([...compose, ...args]), input);

// WSL stops a distro once no Windows process uses it, and the containers with
// it. One idle process keeps it up; `down` ends that process.
const KEEP = "novainsight-keepalive";
function keepAlive() {
  if (!win) return;
  const up = spawnSync("wsl", ["-d", distro, "--exec", "pgrep", "-f", `^${KEEP}`]);
  if (up.status === 0) return;
  spawn("wsl", ["-d", distro, "--exec", "bash", "-c", `exec -a ${KEEP} sleep infinity`], { detached: true, stdio: "ignore", windowsHide: true }).unref();
}

const seedPg = () => dc(["exec", "-T", "postgres", "psql", "-q", "-U", "nova", "-d", "shop"], readFileSync(join(root, "dev/seed/postgres.sql")));
const seedMs = () => dc(["exec", "-T", "mssql", "sh", "-c", 'cat > /tmp/seed.sql && /opt/mssql-tools18/bin/sqlcmd -C -b -I -f 65001 -S localhost -U sa -P "$MSSQL_SA_PASSWORD" -i /tmp/seed.sql'], readFileSync(join(root, "dev/seed/mssql.sql")));
const seedRedis = (keys, db) => run("cargo", ["run", "--release", "-q", "-p", "nova-engine", "--example", "seed_redis", "--", String(keys), String(db)]);

// The first line that isn't empty. Throws when the server can't be asked, so
// that's never mistaken for missing data.
function ask(service, args, input) {
  const [cmd, all] = docker([...compose, "exec", "-T", service, ...args]);
  const r = spawnSync(cmd, all, { cwd: root, input, encoding: "utf8" });
  if (r.status !== 0) throw new Error(`${service} didn't answer: ${(r.stderr || r.stdout || String(r.error)).trim()}`);
  return r.stdout.split(/\r?\n/).map((l) => l.trim()).find(Boolean) ?? "";
}

// Refunds are filled last, so with rows there the rest is there too.
const hasPg = () => Number(ask("postgres", ["psql", "-U", "nova", "-d", "shop", "-Atc", "select coalesce(pg_relation_size(to_regclass('public.refunds')), 0)"])) > 0;
const msRows = `set nocount on;
if object_id('Billing.dbo.refunds') is null select 0
else exec('select count(*) from Billing.dbo.refunds');`;
const hasMs = () => Number(ask("mssql", ["sh", "-c", 'cat > /tmp/ask.sql && /opt/mssql-tools18/bin/sqlcmd -C -b -h -1 -W -S localhost -U sa -P "$MSSQL_SA_PASSWORD" -i /tmp/ask.sql'], msRows)) > 0;
// Many keys expire, a good quarter of them within the hour.
const hasRedis = (keys, db) => Number(ask("redis", ["redis-cli", "-n", String(db), "dbsize"]).replace(/\D/g, "")) >= keys * 0.8;

const APP_PORT = 1430;
const taken = (port) =>
  new Promise((ok) => {
    const s = connect(port, "localhost");
    s.on("connect", () => (s.destroy(), ok(true)));
    s.on("error", () => ok(false));
  });

/** Closes the app that `start` or `npm run app` opened. Its dev server ends with it. */
function closeApp() {
  // Its path can be relative there, so only the end of it is sure.
  if (!win) return void spawnSync("pkill", ["-f", "target/debug/novainsight$"]);
  const path = join(root, "target", "debug", "novainsight.exe");
  const script = "Get-Process novainsight -ErrorAction SilentlyContinue | Where-Object Path -eq $env:NOVA_APP | ForEach-Object { [void]$_.CloseMainWindow(); if (-not $_.WaitForExit(5000)) { $_.Kill() } }; exit 0";
  spawnSync("powershell.exe", ["-NoProfile", "-Command", script], { stdio: "inherit", env: { ...process.env, NOVA_APP: path } });
}

const commands = {
  async start() {
    if (await taken(APP_PORT)) throw new Error(`Port ${APP_PORT} is in use, so the app can't start. If NovaInsight is open already, run npm stop first. Otherwise close the other program.`);
    await commands.up();
    await commands.fill();
    console.log("Opening the app. npm stop closes it and the servers");
    await run(process.execPath, [join(root, "node_modules/@tauri-apps/cli/tauri.js"), "dev"]);
  },
  async stop() {
    closeApp();
    await commands.down();
  },
  // Only what's missing, so changes to PostgreSQL and SQL Server stay.
  async fill() {
    const missing = [
      ["PostgreSQL", hasPg, seedPg],
      ["SQL Server", hasMs, seedMs],
      ["Redis, 50 thousand keys", () => hasRedis(50_000, 0), () => seedRedis(50_000, 0)],
      ["Redis, 5 million keys", () => hasRedis(5_000_000, 1), () => seedRedis(5_000_000, 1)],
    ];
    for (const [name, has, seed] of missing) {
      if (has()) {
        console.log(`${name}: has its data`);
      } else {
        console.log(`${name}: filling`);
        await seed();
      }
    }
  },
  async up() {
    keepAlive();
    mkdirSync(join(root, "dev/tls"), { recursive: true });
    await dc(["run", "--rm", "--no-deps", "-T", "-v", "./dev/tls:/out", "-v", "./dev/certs.sh:/certs.sh:ro", "--entrypoint", "sh", "postgres", "/certs.sh"]);
    await dc(["up", "-d", "--wait"]);
  },
  async seed() {
    // Let every server finish, then report the ones that failed.
    const done = await Promise.allSettled([seedPg(), seedMs(), seedRedis(50_000, 0)]);
    const failed = done.flatMap((r, i) => (r.status === "rejected" ? [`${["PostgreSQL", "SQL Server", "Redis"][i]}: ${r.reason.message}`] : []));
    if (failed.length) throw new Error(`Seeding failed. ${failed.join(", ")}`);
    console.log("PostgreSQL, SQL Server and Redis are seeded");
  },
  "seed-big": () => seedRedis(5_000_000, 1),
  status: () => dc(["ps"]),
  async down() {
    await dc(["stop"]);
    if (win) spawnSync("wsl", ["-d", distro, "--exec", "pkill", "-f", `^${KEEP}`]);
  },
  wipe: () => dc(["down", "--volumes"]),
};
const cmd = commands[process.argv[2]];
if (!cmd) {
  console.error(`Usage: node scripts/db.mjs ${Object.keys(commands).join(" | ")}`);
  process.exit(2);
}
try {
  await cmd();
} catch (e) {
  console.error(e.message);
  process.exit(1);
}
