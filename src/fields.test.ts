import { expect, test } from "vitest";
import { emptyFields, type Fields, fromAddress, toAddress } from "./fields";

const f = (change: Partial<Fields>): Fields => ({ ...emptyFields(), ...change });

test("builds an address from the fields, without a password", () => {
  expect(toAddress(f({ host: "" }))).toBe("");
  expect(toAddress(f({ host: " cache.example ", user: "dreemai", tls: true }))).toBe("rediss://dreemai@cache.example:6379");
  expect(toAddress(f({ host: "127.0.0.1", port: "16379", database: "1" }))).toBe("redis://127.0.0.1:16379/1");
  expect(toAddress(f({ engine: "postgres", host: "db", user: "ai agent", database: "shop", unchecked: true }))).toBe("postgres://ai%20agent@db:5432/shop?sslmode=require");
  expect(toAddress(f({ engine: "sqlserver", host: "::1", user: "sa", database: "Billing", unchecked: true }))).toBe("sqlserver://sa@[::1]:1433/Billing?trustServerCertificate=true");
  // Not checking means nothing when nothing is encrypted.
  expect(toAddress(f({ host: "cache", unchecked: true }))).toBe("redis://cache:6379");
  expect(toAddress(f({ host: "cache", tls: true, unchecked: true }))).toBe("rediss://cache:6379#insecure");
});

test("names a certificate file only when it's checked with", () => {
  const rds = "/Users/ada/certs/ap-southeast-1-bundle.pem";
  expect(toAddress(f({ engine: "postgres", host: "db", user: "u", certificate: ` ${rds} ` }))).toBe(`postgres://u@db:5432?sslrootcert=${rds}`);
  expect(toAddress(f({ host: "cache", tls: true, certificate: "/ca.pem" }))).toBe("rediss://cache:6379?sslrootcert=/ca.pem");
  expect(toAddress(f({ engine: "sqlserver", host: "db", certificate: String.raw`C:\certs\my db.crt` }))).toBe("sqlserver://db:1433?serverCertificate=C:%5Ccerts%5Cmy%20db.crt");
  // Not checking, or not encrypting, leaves it out: the engine would refuse both.
  expect(toAddress(f({ engine: "postgres", host: "db", unchecked: true, certificate: rds }))).toBe("postgres://db:5432?sslmode=require");
  expect(toAddress(f({ host: "cache", certificate: "/ca.pem" }))).toBe("redis://cache:6379");
  expect(fromAddress(`postgres://u@db/shop?sslrootcert=${encodeURIComponent(rds)}`)!.fields.certificate).toBe(rds);
});

test("takes an address apart, and back to the same address", () => {
  for (const address of ["rediss://dreemai@cache.example:6379", "redis://127.0.0.1:16379/1", "postgres://ai%20agent@db:5432/shop?sslmode=require", "sqlserver://sa@[::1]:1433/Billing?trustServerCertificate=true", "rediss://cache:6379#insecure", "postgres://u@db:5432/shop?sslrootcert=/certs/ca%2B1%20x.pem", "rediss://cache:6379?sslrootcert=/ca.pem", "sqlserver://sa@db:1433/Billing?serverCertificate=C:%5Cdb.crt"])
    expect(toAddress(fromAddress(address)!.fields)).toBe(address);
  expect(fromAddress("postgresql://u@db/shop")!.fields).toEqual(f({ engine: "postgres", host: "db", user: "u", database: "shop" }));
});

test("moves a password in the address to its own field", () => {
  const taken = fromAddress("rediss://dreemai:p%40ss.word@cache.example:6379")!;
  expect(taken.password).toBe("p@ss.word");
  expect(toAddress(taken.fields)).toBe("rediss://dreemai@cache.example:6379");
});

test("leaves what the fields can't hold as an address", () => {
  for (const address of ["Server=db;Database=x", "postgres://u@db/shop?sslrootcert=/ca.pem&sslmode=verify-ca", "postgres://u@db/shop?sslrootcert=", "redis://cache/0?sslrootcert=/ca.pem", "rediss://cache/0?sslrootcert=/ca.pem#insecure", "sqlserver://db/x?sslrootcert=/ca.pem", "postgres://u@db/shop?sslmode=disable", "sqlserver://sa@db/x?instance=SQL", "redis://cache/0?pass=x", "postgres://u@/shop?host=/tmp", "https://example.com", "nonsense"])
    expect(fromAddress(address), address).toBeNull();
});
