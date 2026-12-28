import { expect, test } from "vitest";
import { statusText } from "./status";

test("says a status in words", () => {
  const time = () => "14:02";
  expect(statusText(undefined, time)).toBe("Checking whether the server answers…");
  expect(statusText({ state: "checking" }, time)).toBe("Checking whether the server answers…");
  expect(statusText({ state: "up", server: "PostgreSQL 17.2", ms: 23, at: 0 }, time)).toBe("PostgreSQL 17.2 answered in 23 ms. Checked at 14:02.");
  expect(statusText({ state: "up", server: "", ms: 2340, at: 0 }, time)).toBe("The server answered in 2.3 s. Checked at 14:02.");
  expect(statusText({ state: "down", reason: "The server didn’t answer in time.", at: 0 }, time)).toBe("Can’t connect. The server didn’t answer in time. Checked at 14:02.");
});
