// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Draft } from "../draft.svelte.ts";
import WhereFilter from "./WhereFilter.svelte";

afterEach(cleanup);

const media: Schema = { slug: "media", upload: {}, fields: [{ name: "alt", type: "text" }] };

test("an upload field's filter options for images read back as Images only, which turns them off", async () => {
  const set = vi.fn();
  const field: Field = { name: "cover", type: "upload", relationTo: "media", filterOptions: { mimeType: { like: "image" } } };
  render(WhereFilter, { props: { draft: { set } as unknown as Draft, field, key: "filterOptions", label: "Only offer", target: media, schemas: [] } });
  expect(screen.getByRole("button", { name: "Remove filter: Type contains “image”" })).toBeTruthy();
  const images = screen.getByRole("button", { name: "Images only" });
  expect(images.getAttribute("aria-pressed")).toBe("true");
  await fireEvent.click(images);
  expect(set).toHaveBeenCalledWith(field, "filterOptions", undefined);
});
