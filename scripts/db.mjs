// Local test servers: node scripts/db.mjs up | seed | seed-big | status | down | wipe
// On Windows, Docker runs inside WSL (NOVA_WSL_DISTRO, default Ubuntu). Elsewhere it's called directly.
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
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

const commands = {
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
