import { useEffect, useMemo, useRef, useState } from "react";
import type { KeyNode } from "./api";
import { type Mode, roleOf } from "./colours";
import { bytes, count } from "./format";
import { type Rect, treemap } from "./treemap";

export type Path = string[];
export type Size = "bytes" | "keys";

interface Tile {
  node: KeyNode;
  path: Path;
  rect: Rect;
  /** A prefix's title strip, rather than a block. */
  head: boolean;
  /** The whole frame, for a title strip. */
  frame?: Rect;
}

interface Props {
  root: KeyNode;
  rootPath: Path;
  size: Size;
  mode: Mode;
  selected: Path;
  light: boolean;
  onSelect: (p: Path) => void;
  onZoom: (p: Path) => void;
}

const HEAD = 24;
const same = (a: Path, b: Path) => a.length === b.length && a.every((p, i) => p === b[i]);
const inside = (r: Rect, x: number, y: number) => x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;

function layout(root: KeyNode, rootPath: Path, size: Size, w: number, h: number): Tile[] {
  // A floor keeps small prefixes big enough to click. Sizes are always printed,
  // so the block is a guide and the number is the truth.
  const values = (nodes: KeyNode[], floor: number) => {
    const total = nodes.reduce((a, n) => a + n[size], 0) || nodes.length;
    return nodes.map((n) => Math.max(n[size], total * floor));
  };
  const sorted = (nodes: KeyNode[]) => [...nodes].sort((a, b) => b[size] - a[size]);
  const groups = sorted(root.children.length ? root.children : [root]);
  const frames = treemap(values(groups, 0.004), { x: 0, y: 0, w, h });
  return groups.flatMap((g, i) => {
    const f = { x: frames[i].x + 2, y: frames[i].y + 2, w: frames[i].w - 4, h: frames[i].h - 4 };
    if (f.w < 3 || f.h < 3) return [];
    const path = g === root ? rootPath : [...rootPath, g.name];
    if (f.h < HEAD + 14 || f.w < 40) return [{ node: g, path, rect: f, head: false }];
    const kids = sorted(g.children.length ? g.children : [g]);
    const rects = treemap(values(kids, 0.01), { x: f.x + 2, y: f.y + HEAD, w: f.w - 4, h: f.h - HEAD - 2 });
    return [
      { node: g, path, rect: { ...f, h: HEAD }, head: true, frame: f },
      ...kids.map((k, j) => ({ node: k, path: k === g ? path : [...path, k.name], head: false, rect: { x: rects[j].x + 1, y: rects[j].y + 1, w: Math.max(0, rects[j].w - 2), h: Math.max(0, rects[j].h - 2) } })),
    ];
  });
}

export function KeyMap({ root, rootPath, size, mode, selected, light, onSelect, onZoom }: Props) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [hover, setHover] = useState<Tile | null>(null);

  useEffect(() => {
    const el = canvas.current!.parentElement!;
    const seen = new ResizeObserver(() => setBox({ w: el.clientWidth, h: el.clientHeight }));
    seen.observe(el);
    return () => seen.disconnect();
  }, []);

  const tiles = useMemo(() => layout(root, rootPath, size, box.w, box.h), [root, rootPath, size, box]);

  useEffect(() => {
    const el = canvas.current!;
    const draw = () => {
      const dpr = window.devicePixelRatio || 1;
      el.width = Math.round(box.w * dpr);
      el.height = Math.round(box.h * dpr);
      const c = el.getContext("2d")!;
      c.scale(dpr, dpr);
      c.textBaseline = "middle";
      const css = getComputedStyle(document.documentElement);
      const roles = new Map<string, string>();
      const role = (name: string) => roles.get(name) ?? (roles.set(name, css.getPropertyValue(name).trim()), roles.get(name)!);
      const fill = (r: Rect, radius: number, colour: string) => {
        c.fillStyle = colour;
        c.beginPath();
        c.roundRect(r.x, r.y, r.w, r.h, Math.min(radius, r.w / 2, r.h / 2));
        c.fill();
      };
      const edge = (r: Rect, radius: number, colour: string, width: number) => {
        c.strokeStyle = colour;
        c.lineWidth = width;
        c.beginPath();
        c.roundRect(r.x + width / 2, r.y + width / 2, Math.max(0, r.w - width), Math.max(0, r.h - width), Math.min(radius, r.w / 2, r.h / 2));
        c.stroke();
      };
      const text = (s: string, x: number, y: number, max: number, font: string, colour: string) => {
        c.font = font;
        c.fillStyle = colour;
        let t = s;
        if (c.measureText(t).width > max) {
          while (t.length > 1 && c.measureText(`${t}…`).width > max) t = t.slice(0, -1);
          t += "…";
        }
        if (t.length > 2 || t === s) c.fillText(t, x, y);
      };
      const family = '"Manrope Variable", sans-serif';
      const amount = (n: KeyNode) => (size === "bytes" ? bytes(n.bytes) : `${count(n.keys)} keys`);
      for (const { node, rect: r, head, frame, path } of tiles) {
        if (head) {
          fill(frame!, 8, role("--color-toolbar"));
          edge(frame!, 8, role("--color-line"), 1);
          c.font = `500 10px ${family}`;
          const size = amount(node);
          const w = c.measureText(size).width;
          const room = r.w - 16;
          if (room > w + 40) c.fillStyle = role("--color-fg-secondary"), c.fillText(size, r.x + r.w - 8 - w, r.y + 13);
          text(node.name || "(no prefix)", r.x + 8, r.y + 13, room > w + 40 ? room - w - 8 : room, `600 11px ${family}`, role("--color-fg"));
          continue;
        }
        fill(r, 5, role(roleOf(node, mode)));
        if (r.w > 34 && r.h > 20) text(node.name || "(no prefix)", r.x + 8, r.y + (r.h > 40 ? 14 : r.h / 2), r.w - 16, `600 11px ${family}`, role("--color-on-kind"));
        if (r.w > 44 && r.h > 40) text(amount(node), r.x + 8, r.y + 29, r.w - 16, `500 10px ${family}`, role("--color-on-kind"));
        if (same(path, selected)) edge(r, 5, role("--color-fg"), 2);
      }
      if (hover && !hover.head) edge(hover.rect, 5, role("--color-line-strong"), 1);
    };
    draw();
    // The first draw can come before the font has loaded.
    let live = true;
    void document.fonts.ready.then(() => live && draw());
    return () => {
      live = false;
    };
  }, [tiles, box, mode, size, selected, hover, light]);

  const hit = (e: React.MouseEvent) => {
    const r = canvas.current!.getBoundingClientRect();
    const [x, y] = [e.clientX - r.left, e.clientY - r.top];
    return tiles.find((t) => inside(t.rect, x, y)) ?? null;
  };

  return (
    // The same prefixes are buttons in the side lists, for keyboard and screen readers.
    <canvas
      ref={canvas}
      aria-label="Map of key prefixes by size"
      role="img"
      className="absolute inset-0 h-full w-full"
      onMouseMove={(e) => setHover(hit(e))}
      onMouseLeave={() => setHover(null)}
      onClick={(e) => {
        const t = hit(e);
        if (t) (t.head && t.node.children.length ? onZoom : onSelect)(t.path);
      }}
      onDoubleClick={(e) => {
        const t = hit(e);
        if (t && !t.head && t.path.length - rootPath.length === 2) onZoom(t.path.slice(0, -1));
      }}
    />
  );
}
