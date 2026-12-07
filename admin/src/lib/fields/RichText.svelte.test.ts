// @vitest-environment jsdom
import type { Editor } from "@tiptap/core";
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import { renderField } from "./test-utils.svelte.ts";

// The editor's schema can't make what normalise refuses, so a throw is a bug; this makes one.
vi.mock("#lib/richtext/normalise.ts", async (actual) => ({
  ...(await actual<typeof import("#lib/richtext/normalise.ts")>()),
  normalise: () => {
    throw new Error('rich text: unknown node type "image"');
  },
}));

afterEach(cleanup);

test("an edit normalise can't take is never lost silently: the field says so and Save is blocked", async () => {
  const stored = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] };
  const r = renderField("richText", {}, stored);
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  (box as HTMLElement & { editor: Editor }).editor.commands.insertContent("b");
  await screen.findByText('This text can\'t be saved: rich text: unknown node type "image"');
  expect(r.invalid.get("f")?.message).toBe('can\'t be saved: rich text: unknown node type "image"');
  // Nothing half-made is sent: the value is still the stored one.
  expect(r.emitted()).toEqual(stored);
});

test("a new value from outside clears what the last edit couldn't save", async () => {
  const stored = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] };
  const r = renderField("richText", {}, stored);
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  (box as HTMLElement & { editor: Editor }).editor.commands.insertContent("b");
  await screen.findByText(/This text can't be saved/);
  // The stale dialog's Reload: the stored value again, as a load.
  const fresh = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "theirs" }] }] };
  r.set(fresh);
  await vi.waitFor(() => expect(screen.queryByText(/This text can't be saved/)).toBeNull());
  expect(r.invalid.get("f")).toBeUndefined();
  expect(box.getAttribute("aria-invalid")).toBeNull();
});
