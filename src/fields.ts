import type { Engine } from "./api";
import { engineOf } from "./connections";

/** An address taken apart into what the connection dialog asks for. The
 *  password isn't one of them: it goes to the keychain on its own. */
export interface Fields {
  engine: Engine;
  host: string;
  /** Empty for the usual port. */
  port: string;
  user: string;
  /** A name, or a number on Redis. */
  database: string;
  /** Redis only: the others always encrypt. */
  tls: boolean;
  /** Encrypt without checking who the server is. */
  unchecked: boolean;
  /** A file's full path, empty for none. An authority to trust on PostgreSQL
   *  and Redis, the server's own certificate on SQL Server. */
  certificate: string;
}

export const PORTS: Record<Engine, string> = { redis: "6379", postgres: "5432", sqlserver: "1433" };

export const emptyFields = (engine: Engine = "redis"): Fields => ({ engine, host: "", port: "", user: "", database: "", tls: false, unchecked: false, certificate: "" });

/** Whether the server encrypts at all with these fields. */
export const encrypts = (f: Fields) => f.engine !== "redis" || f.tls;

/** Whether the certificate counts: only for a check, which not checking ends. */
export const checks = (f: Fields) => encrypts(f) && !f.unchecked;

/** The address parameter that names the certificate file. */
const CERTIFICATE: Record<Engine, string> = { redis: "sslrootcert", postgres: "sslrootcert", sqlserver: "serverCertificate" };

/** Keeps a path readable in the address: slashes and colons may stay. */
const pathInQuery = (path: string) => encodeURIComponent(path).replace(/%2F/gi, "/").replace(/%3A/gi, ":");

/** The address the fields stand for, empty while there's no host. */
export function toAddress(f: Fields): string {
  const host = f.host.trim();
  if (!host) return "";
  const scheme = f.engine === "redis" ? (f.tls ? "rediss" : "redis") : f.engine;
  const user = f.user.trim() ? `${encodeURIComponent(f.user.trim())}@` : "";
  const at = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  const port = f.port.trim() || PORTS[f.engine];
  const database = f.database.trim() ? `/${encodeURIComponent(f.database.trim())}` : "";
  const unchecked = encrypts(f) && f.unchecked ? { redis: "#insecure", postgres: "?sslmode=require", sqlserver: "?trustServerCertificate=true" }[f.engine] : "";
  const certificate = checks(f) && f.certificate.trim() ? `?${CERTIFICATE[f.engine]}=${pathInQuery(f.certificate.trim())}` : "";
  return `${scheme}://${user}${at}:${port}${database}${unchecked}${certificate}`;
}

/** The fields of an address, and the password in it if there was one. null
 *  when the fields can't hold all of it, such as other settings or a socket. */
export function fromAddress(address: string): { fields: Fields; password: string | null } | null {
  const text = address.trim();
  if (!text) return { fields: emptyFields(), password: null };
  const scheme = /^([a-z]+):\/\//i.exec(text)?.[1].toLowerCase();
  if (!scheme || !["redis", "rediss", "postgres", "postgresql", "sqlserver", "mssql"].includes(scheme)) return null;
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  if (!url.hostname) return null;
  const engine = engineOf(text);
  const query = [...url.searchParams];
  const only = (key: string, value: string) => query.length === 1 && query[0][0].toLowerCase() === key && query[0][1].toLowerCase() === value;
  // One setting at most: not checking, or the certificate to check with.
  const named = query.length === 1 && query[0][0].toLowerCase() === CERTIFICATE[engine].toLowerCase() && query[0][1] ? query[0][1] : "";
  let unchecked = false;
  if (engine === "redis") {
    if (url.hash && url.hash !== "#insecure") return null;
    unchecked = url.hash === "#insecure";
    if (query.length && (!named || unchecked || scheme !== "rediss")) return null;
  } else {
    if (url.hash) return null;
    if (query.length) {
      unchecked = engine === "postgres" ? only("sslmode", "require") : only("trustservercertificate", "true");
      if (!unchecked && !named) return null;
    }
  }
  const path = url.pathname.replace(/^\//, "");
  if (path.includes("/")) return null;
  const host = url.hostname.replace(/^\[(.*)\]$/, "$1");
  const plain = (s: string) => {
    try {
      return decodeURIComponent(s);
    } catch {
      return s;
    }
  };
  const fields: Fields = {
    engine,
    host,
    port: url.port === PORTS[engine] ? "" : url.port,
    user: plain(url.username),
    database: plain(path),
    tls: scheme === "rediss",
    unchecked,
    certificate: named,
  };
  return { fields, password: url.password ? plain(url.password) : null };
}
