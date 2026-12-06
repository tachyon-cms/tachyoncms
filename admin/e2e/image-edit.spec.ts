import type { Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test } from "./fixtures.ts";
import { bigPng, one, panel, pics, stored } from "./media.ts";

// Big enough to crop by the percent and for the 300 × 300 thumbnail to change with it.
const PICTURE = bigPng(400, 300);
const dialog = (page: Page) => page.getByRole("dialog", { name: "Edit image" });
const focal = (page: Page) => dialog(page).getByRole("slider", { name: "Focal point" });

/** Opens document `id` of `slug` as the Editor, then the image dialog. */
async function open(page: Page, slug: string, id: string) {
  await signIn(page, "editor");
  await page.goto(`/admin/collections/${slug}/${id}/`);
  await panel(page).getByRole("button", { name: "Edit image" }).click();
  await expect(dialog(page)).toBeVisible();
}

type Sized = { width: number; height: number; focalX: number; focalY: number; updatedAt: string; sizes: { thumbnail: { url: string } } };

test.describe("the image dialog", () => {
  test("set focal point and crop by keyboard; sizes regenerate", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "wide.png", { alt: "Wide" }, PICTURE);
    const before = (await one(admin, slug, doc.id)) as unknown as Sized;
    await open(page, slug, doc.id);
    await expect(focal(page)).toBeFocused();
    await expectAccessible(page);

    await page.keyboard.press("Shift+ArrowRight");
    await expect(focal(page)).toHaveAttribute("aria-valuetext", "60% across, 50% down");
    await dialog(page).getByRole("spinbutton", { name: "Width" }).fill("50");
    await dialog(page).getByRole("spinbutton", { name: "Height" }).fill("50");
    await dialog(page).getByRole("spinbutton", { name: "X" }).fill("25");
    await dialog(page).getByRole("spinbutton", { name: "Y" }).fill("25");
    await expect(dialog(page).getByText("Crops to 200 × 150 px")).toBeVisible();
    await dialog(page).getByRole("button", { name: "Save" }).click();
    await expect(dialog(page)).toBeHidden();
    await expect(panel(page).getByText("Image saved.")).toBeVisible();
    await expect(panel(page).getByRole("button", { name: "Edit image" })).toBeFocused();
    await expect(panel(page).getByText("200 × 150 px").first()).toBeVisible();

    const after = (await one(admin, slug, doc.id)) as unknown as Sized;
    // The focal point, inside the crop: 60% across the image is 70% across the part kept.
    expect([after.width, after.height, after.focalX, after.focalY]).toEqual([200, 150, 70, 50]);
    expect(after.sizes.thumbnail.url).not.toBe(before.sizes.thumbnail.url);
    expect(Date.parse(after.updatedAt)).toBeGreaterThan(Date.parse(before.updatedAt));
    // The next save goes on the edit's updatedAt: no stale question.
    await page.getByLabel("Alt").fill("Cropped");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByText("Saved.", { exact: true })).toBeVisible();
    expect((await one(admin, slug, doc.id)).alt).toBe("Cropped");
  });

  test("a focal point alone keeps the file and stores where it is", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "focal.png", {}, PICTURE);
    const before = (await one(admin, slug, doc.id)) as unknown as Sized & { filename: string; filesize: number };
    await open(page, slug, doc.id);
    const sent = page.waitForRequest((r) => r.method() === "PATCH" && r.url().includes(`/api/${slug}/${doc.id}`));
    await page.keyboard.press("Shift+ArrowLeft");
    await page.keyboard.press("ArrowDown");
    await dialog(page).getByRole("button", { name: "Save" }).click();
    expect((await sent).postDataJSON()).toEqual({ uploadEdits: { focalPoint: { x: 40, y: 51 } } });
    await expect(panel(page).getByText("Image saved.")).toBeVisible();
    const after = (await one(admin, slug, doc.id)) as unknown as Sized & { filename: string; filesize: number };
    expect([after.focalX, after.focalY]).toEqual([40, 51]);
    expect([after.width, after.height, after.filename, after.filesize]).toEqual([before.width, before.height, before.filename, before.filesize]);
  });

  test("a click sets the focal point and a dragged handle crops", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "drag.png", {}, PICTURE);
    await open(page, slug, doc.id);
    const box = (await dialog(page).locator(".frame img").boundingBox())!;
    await page.mouse.click(box.x + box.width * 0.25, box.y + box.height * 0.75);
    await expect(focal(page)).toHaveAttribute("aria-valuetext", "25% across, 75% down");
    const corner = (await dialog(page).getByRole("button", { name: "Crop corner, bottom right" }).boundingBox())!;
    await page.mouse.move(corner.x + corner.width / 2, corner.y + corner.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.8, { steps: 5 });
    await page.mouse.up();
    await expect(dialog(page).getByRole("spinbutton", { name: "Width" })).toHaveValue("50");
    await expect(dialog(page).getByRole("spinbutton", { name: "Height" })).toHaveValue("80");
    // The drag didn't move the focal point.
    await expect(focal(page)).toHaveAttribute("aria-valuetext", "25% across, 75% down");
  });

  test("Cancel and Escape leave the image as it was", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "keep.png", {}, PICTURE);
    await open(page, slug, doc.id);
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("Escape");
    await expect(dialog(page)).toBeHidden();
    await expect(panel(page).getByRole("button", { name: "Edit image" })).toBeFocused();
    await panel(page).getByRole("button", { name: "Edit image" }).click();
    await expect(focal(page)).toHaveAttribute("aria-valuetext", "50% across, 50% down");
    await dialog(page).getByRole("button", { name: "Cancel" }).click();
    await expect(dialog(page)).toBeHidden();
    expect((await one(admin, slug, doc.id)).updatedAt).toBe(doc.updatedAt);
  });

  test("a refused edit keeps the dialog open with the server's reason", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "refused.png", {}, PICTURE);
    await open(page, slug, doc.id);
    // Crops turned off on the server after the screen read the schema.
    const schema = (await (await admin.get(`/api/admin/collections/${slug}`)).json()) as { schema: { upload: Record<string, unknown> } };
    const res = await admin.put(`/api/admin/collections/${slug}`, { data: { schema: { ...schema.schema, upload: { ...schema.schema.upload, crop: false } } } });
    expect(res.status(), await res.text()).toBe(200);
    await dialog(page).getByRole("spinbutton", { name: "Width" }).fill("50");
    await dialog(page).getByRole("button", { name: "Save" }).click();
    await expect(dialog(page).getByRole("alert")).toContainText("this collection's images can't be cropped");
    await expect(dialog(page)).toBeVisible();
    await expectAccessible(page);
    expect((await one(admin, slug, doc.id)).width).toBe(400);
  });

  test("an edit on a stale document asks first", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "stale.png", { alt: "Old" }, PICTURE);
    await open(page, slug, doc.id);
    const res = await admin.patch(`/api/${slug}/${doc.id}`, { data: { alt: "Changed there" } });
    expect(res.status(), await res.text()).toBe(200);
    await dialog(page).getByRole("spinbutton", { name: "Height" }).fill("50");
    await dialog(page).getByRole("button", { name: "Save" }).click();
    const stale = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(stale).toBeVisible();
    await stale.getByRole("button", { name: "Save my changes" }).click();
    await expect(panel(page).getByText("Image saved.")).toBeVisible();
    const after = await one(admin, slug, doc.id);
    expect([after.height, after.alt]).toEqual([150, "Changed there"]);
  });

  test("in a collection with drafts, the edit changes the draft; the live image stays until Publish", async ({ page, admin }) => {
    const doc = await stored(admin, "photos", `live-${crypto.randomUUID().slice(0, 8)}.png`, { alt: "Live" }, PICTURE);
    const pub = await admin.post(`/api/photos/${doc.id}/publish`, { data: {} });
    expect(pub.status(), await pub.text()).toBe(200);
    const width = async (draft: boolean) =>
      ((await (await admin.get(`/api/photos/${doc.id}?depth=0${draft ? "&draft=true" : ""}`)).json()) as { width: number }).width;
    await open(page, "photos", doc.id);
    await dialog(page).getByRole("spinbutton", { name: "Width" }).fill("25");
    await dialog(page).getByRole("button", { name: "Save" }).click();
    await expect(panel(page).getByText("Image saved.")).toBeVisible();
    expect([await width(false), await width(true)]).toEqual([400, 100]);
    await page.getByRole("button", { name: "Publish changes" }).click();
    await expect(page.getByText("Published.")).toBeVisible();
    expect(await width(false)).toBe(100);
  });

  test("no Edit image with crop and focal point off, or for a file that isn't an image", async ({ page, admin }) => {
    const off = await pics(admin, { crop: false, focalPoint: false });
    const image = await stored(admin, off, "plain.png", {}, PICTURE);
    const on = await pics(admin);
    const res = await admin.post(`/api/${on}`, {
      multipart: { file: { name: "menu.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4\n%%EOF\n") }, _data: "{}" },
    });
    expect(res.status(), await res.text()).toBe(201);
    const pdf = (await res.json()) as { id: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${off}/${image.id}/`);
    await expect(panel(page).getByText("plain.png", { exact: true })).toBeVisible();
    await expect(panel(page).getByRole("button", { name: "Edit image" })).toHaveCount(0);
    await page.goto(`/admin/collections/${on}/${pdf.id}/`);
    await expect(panel(page).getByText("menu.pdf", { exact: true })).toBeVisible();
    await expect(panel(page).getByRole("button", { name: "Edit image" })).toHaveCount(0);
  });
});
