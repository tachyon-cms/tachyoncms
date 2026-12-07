import type { Page } from "@playwright/test";
import { ADMIN, expect, expectAccessible, signIn, test, uniqueTitle } from "./fixtures.ts";

// Far from UTC, so a date-time that slipped through `Date` in the wrong zone would show.
test.use({ timezoneId: "Pacific/Auckland" });

/** A field's control by its label, "(required)" or not. */
// Not a button: the rich text toolbar has a Code button of its own.
const field = (page: Page, name: string) => page.getByLabel(new RegExp(`^${name}(\\s\\(required\\))?$`)).and(page.locator(":not(button)"));
const group = (page: Page, name: string) => page.getByRole("group", { name });
// Create on a new document, Save on a stored one.
const save = (page: Page) => page.getByRole("button", { name: /^(Save|Create)$/ });

test.describe("field editors", { tag: "@cross" }, () => {
  test("each scalar kind saves and reloads", async ({ page, admin }) => {
    const title = uniqueTitle("Kinds");
    await signIn(page, "admin");
    await page.goto("/admin/collections/kinds/new/");
    await expect(page.getByRole("heading", { level: 1, name: "Add new kind" })).toBeVisible();
    await expect(page.getByText("Made from Text when you first save")).toBeVisible();
    await expectAccessible(page);

    await field(page, "Text").fill(title);
    await expect(page.getByText("Made from Text when you first save")).toBeVisible();
    await field(page, "Textarea").fill("two\nlines");
    await field(page, "Number").fill("12.5");
    await field(page, "Boolean").check();
    await group(page, "Date").getByLabel("Date").fill("2026-03-08");
    await group(page, "Date").getByLabel("Time").fill("09:30");
    await expect(group(page, "Date").getByText("Pacific/Auckland")).toBeVisible();
    await field(page, "Day").fill("2026-03-08");
    await field(page, "Email").fill("someone@example.com");
    await field(page, "Url").fill("https://example.com/a");
    await field(page, "Select").selectOption({ label: "Two" });
    await page.getByRole("radiogroup", { name: "Radio" }).getByLabel("right").check();
    await field(page, "Code").fill("<p>hi</p>");
    await group(page, "Point").getByLabel("Longitude").fill("-0.1276");
    await group(page, "Point").getByLabel("Latitude").fill("51.5072");
    await field(page, "Json").fill('{"a": [1, 2]}');
    for (const tag of ["red", "blue"]) {
      await field(page, "Tags").fill(tag);
      await field(page, "Tags").press("Enter");
    }
    await field(page, "Scores").fill("3");
    await field(page, "Scores").press("Enter");
    const colours = page.getByRole("combobox", { name: "Colours" });
    await colours.fill("pink");
    await colours.press("ArrowDown");
    await expect(page.getByRole("option", { name: "Hot pink" })).toHaveAttribute("aria-selected", "true");
    await expectAccessible(page);
    await colours.press("Enter");
    await save(page).click();

    await expect(page).toHaveURL(/\/admin\/collections\/kinds\/[0-9a-f-]{36}\/$/);
    const id = /kinds\/([^/]+)\//.exec(page.url())![1];
    await expect(page.getByRole("heading", { level: 1, name: title })).toBeVisible();

    // What the server stored is what was typed, the date-time in UTC.
    const stored = (await (await admin.get(`/api/kinds/${id}`)).json()) as Record<string, unknown>;
    expect(stored).toMatchObject({
      text: title,
      textarea: "two\nlines",
      number: 12.5,
      boolean: true,
      day: "2026-03-08",
      email: "someone@example.com",
      url: "https://example.com/a",
      select: "two",
      radio: "right",
      code: "<p>hi</p>",
      point: [-0.1276, 51.5072],
      json: { a: [1, 2] },
      tags: ["red", "blue"],
      scores: [3],
      colours: ["pink"],
      slug: title.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
    });
    expect(Date.parse(stored.date as string)).toBe(Date.parse("2026-03-07T20:30:00Z"));

    await page.reload();
    await expect(field(page, "Text")).toHaveValue(title);
    await expect(field(page, "Textarea")).toHaveValue("two\nlines");
    await expect(field(page, "Number")).toHaveValue("12.5");
    await expect(field(page, "Boolean")).toBeChecked();
    await expect(group(page, "Date").getByLabel("Date")).toHaveValue("2026-03-08");
    await expect(group(page, "Date").getByLabel("Time")).toHaveValue("09:30");
    await expect(field(page, "Day")).toHaveValue("2026-03-08");
    await expect(field(page, "Email")).toHaveValue("someone@example.com");
    await expect(field(page, "Url")).toHaveValue("https://example.com/a");
    await expect(page.getByRole("link", { name: /^Open/ })).toHaveAttribute("rel", "noopener noreferrer");
    await expect(field(page, "Select")).toHaveValue("two");
    await expect(page.getByRole("radiogroup", { name: "Radio" }).getByLabel("right")).toBeChecked();
    await expect(field(page, "Code")).toHaveValue("<p>hi</p>");
    await expect(group(page, "Point").getByLabel("Longitude")).toHaveValue("-0.1276");
    await expect(field(page, "Slug")).toHaveValue(stored.slug as string);
    expect(JSON.parse(await field(page, "Json").inputValue())).toEqual({ a: [1, 2] });
    await expect(page.getByRole("button", { name: /^Remove (red|blue)$/ })).toHaveCount(2);
    await expect(page.getByRole("button", { name: "Remove Hot pink" })).toBeVisible();
    await expectAccessible(page);

    // Opening is never dirty; a change is, and saving it sends it.
    await expect(save(page)).toBeDisabled();
    await field(page, "Textarea").fill("changed");
    await save(page).click();
    await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    await expect(save(page)).toBeDisabled();
    await page.reload();
    await expect(field(page, "Textarea")).toHaveValue("changed");
    await expect(field(page, "Number")).toHaveValue("12.5");
  });

  test("a $user.id field says it's set on save, then shows who made it", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/collections/kinds/new/");
    const owner = field(page, "Owner");
    await expect(owner).toHaveValue("You (set on save)");
    await expect(owner).toHaveAttribute("aria-readonly", "true");
    await field(page, "Text").fill(uniqueTitle("Owned"));
    await save(page).click();
    await expect(page).toHaveURL(/\/kinds\/[0-9a-f-]{36}\/$/);
    // Stored, it's a users link like any other; an Admin's access lets them change it.
    await expect(page.getByRole("list", { name: "Owner: chosen" }).getByRole("link")).toHaveText(ADMIN.name);
    await expect(page.getByRole("combobox", { name: "Owner" })).toBeVisible();
  });

  test("a refused save names the field and keeps what was typed", async ({ page }) => {
    await signIn(page, "editor");
    await page.goto("/admin/collections/kinds/new/");
    await field(page, "Email").fill("not an email");
    // Entries the editors can't read block the save too, rather than saving the old value.
    await field(page, "Number").fill("12x");
    await group(page, "Point").getByLabel("Longitude").fill("1");
    await field(page, "Json").fill("{");
    await save(page).click();
    const summary = page.locator(".summary");
    await expect(summary).toBeFocused();
    await expect(summary.getByRole("heading")).toHaveText("There are 5 things to fix:");
    await expect(summary.getByRole("listitem")).toHaveText([
      "Text: is required",
      "Number: expected a number",
      "Email: expected an email address",
      "Point: Latitude is required",
      /^Json: not valid JSON: /,
    ]);
    // Each item links to its field.
    await expect(summary.getByRole("link")).toHaveCount(5);
    await summary.getByRole("link", { name: "Number: expected a number" }).click();
    await expect(field(page, "Number")).toBeFocused();
    await expect(page.getByText("Text is required")).toBeVisible();
    await expect(page.getByText("Json not valid JSON:")).toBeVisible();
    await expect(field(page, "Text")).toHaveAttribute("aria-invalid", "true");
    await expect(field(page, "Email")).toHaveValue("not an email");
    await expect(field(page, "Number")).toHaveValue("12x");
    await expect(field(page, "Json")).toHaveValue("{");
    await expectAccessible(page);
  });
});
