/** Percent across and down the image, 0 to 100. */
export type Point = { x: number; y: number };
/** A crop, in percent of the image's width (`x`, `width`) and height (`y`, `height`). */
export type Rect = { x: number; y: number; width: number; height: number };
/** A crop handle: a side or corner by compass point, or the whole rectangle. */
export type Handle = "n" | "ne" | "e" | "se" | "s" | "sw" | "w" | "nw" | "move";

/** The whole image: no crop. */
export const FULL: Rect = { x: 0, y: 0, width: 100, height: 100 };
/** The narrowest a crop gets, so it never loses its area. */
const MIN = 1;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** The step an arrow key takes: 1%, or 10% with Shift; null for any other key. */
export function arrow(key: string, shift: boolean): Point | null {
  const step = shift ? 10 : 1;
  const d = ({ ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] } as Record<string, [number, number]>)[key];
  return d ? { x: d[0] * step, y: d[1] * step } : null;
}

/** `p` moved by arrow `key`, kept on the image; `p` itself for any other key. */
export function moveFocal(p: Point, key: string, shift: boolean): Point {
  const d = arrow(key, shift);
  return d ? { x: clamp(p.x + d.x, 0, 100), y: clamp(p.y + d.y, 0, 100) } : p;
}

/** `r` with `handle` moved by `dx`, `dy` percent: the edges it holds move, the others stay;
 * `move` shifts the whole rectangle. Always inside the image and at least 1% each way. */
export function moveHandle(r: Rect, handle: Handle, dx: number, dy: number): Rect {
  if (handle === "move") return { ...r, x: clamp(r.x + dx, 0, 100 - r.width), y: clamp(r.y + dy, 0, 100 - r.height) };
  let [left, top, right, bottom] = [r.x, r.y, r.x + r.width, r.y + r.height];
  if (handle.includes("w")) left = clamp(left + dx, 0, right - MIN);
  if (handle.includes("e")) right = clamp(right + dx, left + MIN, 100);
  if (handle.includes("n")) top = clamp(top + dy, 0, bottom - MIN);
  if (handle.includes("s")) bottom = clamp(bottom + dy, top + MIN, 100);
  return { x: left, y: top, width: right - left, height: bottom - top };
}

const same = (a: Rect, b: Rect) => a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
const hundredths = (v: number) => Math.round(v * 100) / 100;

/** `crop` of a `width` × `height` image in whole pixels, as the server will cut it: each value
 * rounded, and the size giving way where rounding both would reach past the edge. */
export function cropPixels(crop: Rect, width: number, height: number): Rect {
  const px = (start: number, size: number, whole: number) => {
    const at = Math.max(0, Math.min(Math.round((start * whole) / 100), whole - 1));
    return [at, clamp(Math.round((size * whole) / 100), 1, whole - at)];
  };
  const [x, w] = px(crop.x, crop.width, width);
  const [y, h] = px(crop.y, crop.height, height);
  return { x, y, width: w, height: h };
}

/** What a PATCH's `uploadEdits` asks for, or null when nothing changed. A crop goes in whole
 * pixels: the server rounds each percent on its own, so half a pixel both ways could reach
 * past the edge and be refused. The focal point is the new file's, so a crop makes it a point
 * within the part kept. */
export function imageEdits(
  { crop, focal }: { crop: Rect; focal: Point },
  o: { crop: boolean; focal: boolean; width: number; height: number; from: Point },
): { crop?: Rect & { unit: "px" }; focalPoint?: Point } | null {
  const px = cropPixels(crop, o.width, o.height);
  // A crop that rounds to every pixel would only make the same image again.
  const whole = same(px, { x: 0, y: 0, width: o.width, height: o.height });
  if (!o.crop || same(crop, FULL) || whole) return o.focal && (focal.x !== o.from.x || focal.y !== o.from.y) ? { focalPoint: focal } : null;
  const out: ReturnType<typeof imageEdits> = { crop: { ...px, unit: "px" } };
  if (o.focal) {
    const within = (v: number, start: number, size: number) => hundredths(clamp(((v - start) / size) * 100, 0, 100));
    out.focalPoint = { x: within(focal.x, crop.x, crop.width), y: within(focal.y, crop.y, crop.height) };
  }
  return out;
}
