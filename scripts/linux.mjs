// Linux installers from any computer with Docker: node scripts/linux.mjs build | smoke
// On Windows, Docker runs inside WSL (NOVA_WSL_DISTRO, default Ubuntu). They land in target/linux.
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const distro = process.env.NOVA_WSL_DISTRO ?? "Ubuntu";

function docker(...args) {
  const [cmd, all] = process.platform === "win32" ? ["wsl", ["-d", distro, "--cd", root, "--exec", "docker", ...args]] : ["docker", args];
  const done = spawnSync(cmd, all, { cwd: root, stdio: "inherit" });
  if (done.status !== 0) process.exit(done.status ?? 1);
}

const IMAGE = "novainsight-linux";
const commands = {
  // The volumes keep downloads and compiled code between builds.
  build: () => docker("run", "--rm", "-v", ".:/src", "-v", `${IMAGE}-work:/work`, "-v", `${IMAGE}-cargo:/root/.cargo/registry`, "-v", `${IMAGE}-cache:/root/.cache`, IMAGE, "sh", "/src/dev/linux/build.sh"),
  // On the host's network, so the app finds the local test servers.
  smoke: () => docker("run", "--rm", "--network", "host", "-v", "./target/linux:/out", "-v", "./dev/linux/smoke.sh:/smoke.sh:ro", IMAGE, "sh", "/smoke.sh"),
};
const cmd = commands[process.argv[2]];
if (!cmd) {
  console.error(`Usage: node scripts/linux.mjs ${Object.keys(commands).join(" | ")}`);
  process.exit(2);
}
docker("build", "-q", "-t", IMAGE, "dev/linux");
cmd();
