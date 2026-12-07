import { deflateSync } from "node:zlib";
import type { APIRequestContext, Page } from "@playwright/test";
import { expect } from "./fixtures.ts";

export const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
  "base64",
);
/** A `w` × `h` PNG of one colour: small to send, slow to make sizes from. */
export function bigPng(w: number, h: number): Buffer {
  const crc = (buf: Buffer) => {
    let c = ~0;
    for (const b of buf) {
      c ^= b;
      for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
    }
    return ~c >>> 0;
  };
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(w, 0);
  head.writeUInt32BE(h, 4);
  head.set([8, 2], 8);
  const rows = Buffer.alloc((w * 3 + 1) * h, 0x80);
  for (let y = 0; y < h; y++) rows[y * (w * 3 + 1)] = 0;
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "binary"), chunk("IHDR", head), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}
export const png = (name: string) => ({ name, mimeType: "image/png", buffer: PNG });
/** An upload collection of its own, out of the sidebar, so no other test sees it. Images and
 * PDFs, a thumbnail size, and whatever `upload` and `extra` add. Returns its slug. */
export async function pics(admin: APIRequestContext, upload: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) {
  const slug = `pics_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Picture", plural: "Pictures" },
      admin: { hidden: true },
      upload: {
        mimeTypes: ["image/*", "application/pdf"],
        imageSizes: [{ name: "thumbnail", width: 300, height: 300 }],
        adminThumbnail: "thumbnail",
        ...upload,
      },
      fields: [{ name: "alt", type: "text" }],
      ...extra,
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

/** A picture uploaded through the API: its id and what the server answered. */
export async function stored(admin: APIRequestContext, slug: string, name: string, data: Record<string, unknown> = {}, buffer: Buffer = PNG) {
  const res = await admin.post(`/api/${slug}?wait=true`, { multipart: { file: { ...png(name), buffer }, _data: JSON.stringify(data) } });
  expect(res.status(), await res.text()).toBe(201);
  return (await res.json()) as { id: string; filename: string; updatedAt: string };
}
export const one = async (admin: APIRequestContext, slug: string, id: string) =>
  (await (await admin.get(`/api/${slug}/${id}?depth=0`)).json()) as Record<string, unknown> & { filename: string; updatedAt: string };
export const panel = (page: Page) => page.getByRole("group", { name: "File", exact: true });
