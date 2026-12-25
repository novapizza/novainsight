export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Squarified treemap (Bruls, Huizing, van Wijk): one rect per value, in the
 *  order given. Best shapes when the values are sorted largest first. */
export function treemap(values: number[], box: Rect): Rect[] {
  const total = values.reduce((a, b) => a + b, 0);
  if (total <= 0 || box.w <= 0 || box.h <= 0) return values.map(() => ({ x: box.x, y: box.y, w: 0, h: 0 }));
  const areas = values.map((v) => (v / total) * box.w * box.h);
  const out: Rect[] = [];
  let { x, y, w, h } = box;
  for (let i = 0; i < areas.length; ) {
    const side = Math.min(w, h);
    let sum = areas[i];
    let min = sum;
    let max = sum;
    let end = i + 1;
    const worst = (s: number, lo: number, hi: number) => Math.max((side * side * hi) / (s * s), (s * s) / (side * side * lo));
    while (end < areas.length) {
      const a = areas[end];
      if (worst(sum + a, Math.min(min, a), Math.max(max, a)) > worst(sum, min, max)) break;
      sum += a;
      min = Math.min(min, a);
      max = Math.max(max, a);
      end++;
    }
    const depth = side > 0 ? sum / side : 0;
    let along = 0;
    for (; i < end; i++) {
      const length = depth > 0 ? areas[i] / depth : 0;
      out.push(w >= h ? { x, y: y + along, w: depth, h: length } : { x: x + along, y, w: length, h: depth });
      along += length;
    }
    if (w >= h) {
      x += depth;
      w = Math.max(0, w - depth);
    } else {
      y += depth;
      h = Math.max(0, h - depth);
    }
  }
  return out;
}
