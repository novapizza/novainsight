import { expect, test } from "vitest";
import { asConnection, guessEnv, hostOf } from "./connections";

test("shows where a connection goes, not who signs in", () => {
  expect([hostOf("redis://ada:pw@cache.example:6379/2"), hostOf("redis://127.0.0.1:16379"), hostOf("nonsense")]).toEqual(["cache.example:6379/2", "127.0.0.1:16379", "nonsense"]);
  const c = asConnection({ id: "7f", name: "Cache", address: "redis://ada@cache.example:6379/2", env: "Staging", hasPassword: true });
  expect([c.url, c.detail]).toEqual(["saved:7f", "Staging, cache.example:6379/2"]);
});

test("takes every other computer for production", () => {
  expect(["redis://localhost:6379", "redis://[::1]/0", "redis://10.0.0.5", "half"].map(guessEnv)).toEqual(["Local", "Local", "Production", "Production"]);
});
