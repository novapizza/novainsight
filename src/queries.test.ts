import { expect, test } from "vitest";
import { drafts, pack, queriesApi, unpack } from "./queries";

test("one database's text is kept as it is", () => {
  expect(pack({ first: "select 1", others: {} })).toBe("select 1");
  expect(pack({ first: "select 1", others: { analytics: "  " } })).toBe("select 1");
  expect(unpack("select 1")).toEqual({ first: "select 1", others: {} });
  expect(pack({ first: "", others: {} })).toBe("");
});

test("several databases' texts come back as they went", () => {
  const kept = { first: 'select "a" from t', others: { analytics: "select 2;\n-- {}", "odd \"name\"": "select 3" } };
  expect(unpack(pack(kept))).toEqual(kept);
  expect(unpack(pack({ first: "", others: { analytics: "select 2" } }))).toEqual({ first: "", others: { analytics: "select 2" } });
});

test("text that only looks like several is someone's text", () => {
  for (const text of ['{"novainsight-drafts":1, oops', '{"novainsight-drafts":1,"first":3,"others":{}}', '{"a": 1}']) expect(unpack(text)).toEqual({ first: text, others: {} });
});

test("what's written in one database isn't in the editor of another", async () => {
  await queriesApi.saveDraft("c", "select * from orders");
  expect(await drafts.get("c")).toBe("select * from orders");
  expect(await drafts.get("c", "analytics")).toBe("");
  drafts.set("c", "analytics", "select * from daily_sales");
  expect([await drafts.get("c"), await drafts.get("c", "analytics")]).toEqual(["select * from orders", "select * from daily_sales"]);
  drafts.flush();
  await new Promise((r) => setTimeout(r));
  // One text for the connection, so deleting the connection deletes all of it.
  expect(unpack((await queriesApi.draft("c"))!)).toEqual({ first: "select * from orders", others: { analytics: "select * from daily_sales" } });
  drafts.forget("c");
  expect(await drafts.get("c", "analytics")).toBe("select * from daily_sales");
});
