import { expect, test } from "vitest";
import { mockRoot } from "./mock";
import { treemap } from "./treemap";

const box = { x: 10, y: 20, w: 900, h: 600 };

test("each block's area matches its share, inside the box, without overlap", () => {
  const values = [500, 300, 120, 50, 20, 9, 1];
  const rects = treemap(values, box);
  rects.forEach((r, i) => {
    expect(r.w * r.h).toBeCloseTo((values[i] / 1000) * 900 * 600, 3);
    expect(r.x).toBeGreaterThanOrEqual(10 - 1e-6);
    expect(r.y).toBeGreaterThanOrEqual(20 - 1e-6);
    expect(r.x + r.w).toBeLessThanOrEqual(910 + 1e-6);
    expect(r.y + r.h).toBeLessThanOrEqual(620 + 1e-6);
    for (const q of rects.slice(i + 1)) {
      const apart = q.x >= r.x + r.w - 1e-6 || r.x >= q.x + q.w - 1e-6 || q.y >= r.y + r.h - 1e-6 || r.y >= q.y + q.h - 1e-6;
      expect(apart).toBe(true);
    }
  });
});

test("nothing to show gives empty blocks, not NaN", () => {
  expect(treemap([], box)).toEqual([]);
  expect(treemap([0, 0], box).every((r) => r.w === 0 && r.h === 0)).toBe(true);
  expect(treemap([1, 0], box)[1].h).toBe(0);
  expect(treemap([1], { ...box, w: 0 })[0].w).toBe(0);
});

test("the mock adds up", () => {
  const root = mockRoot();
  expect(root.bytes).toBeCloseTo(6.4e9, -3);
  expect(root.types.reduce((a, b) => a + b, 0)).toBe(root.keys);
});
