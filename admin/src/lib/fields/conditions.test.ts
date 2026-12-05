// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, expect, test } from "vitest";
import { clientCheck } from "#lib/form/checks.ts";
import type { Field } from "#lib/session.svelte.ts";
import { failuresOf } from "./invalid.svelte.ts";
import { anyShown, whereConditionsHold } from "./layout.ts";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

const when = (equals: string) => ({ condition: { field: "kind", equals } });
const fields: Field[] = [
  { name: "kind", type: "text" },
  { name: "extra", type: "text", admin: { width: "30%", ...when("a") } },
];
const row = (f: Field[] = fields) => ({ name: undefined, label: undefined, fields: f });
const cols = () => (screen.getByLabelText("Kind").closest(".row") as HTMLElement).style.getPropertyValue("--cols");

test("a condition hides and shows a field live; its value stays", async () => {
  const r = renderField("row", row(), { kind: "b", extra: "kept" }, { path: "", doc: true });
  expect(screen.queryByLabelText("Extra")).toBeNull();
  await fireEvent.input(screen.getByLabelText("Kind"), { target: { value: "a" } });
  expect((screen.getByLabelText("Extra") as HTMLInputElement).value).toBe("kept");
  await fireEvent.input(screen.getByLabelText("Kind"), { target: { value: "c" } });
  expect(screen.queryByLabelText("Extra")).toBeNull();
  expect(r.emitted()).toEqual({ kind: "c", extra: "kept" });
});

test("a row counts only the children it shows", async () => {
  renderField("row", row(), { kind: "b" }, { path: "", doc: true });
  expect(cols()).toBe("minmax(0, 1fr)");
  await fireEvent.input(screen.getByLabelText("Kind"), { target: { value: "a" } });
  expect(cols()).toBe("minmax(0, 1fr) minmax(0, 30%)");
});

test("a hidden field's editor state doesn't move to the field after it", async () => {
  const three: Field[] = [
    { name: "kind", type: "text" },
    { name: "first", type: "number", admin: when("a") },
    { name: "second", type: "number" },
  ];
  renderField("row", row(three), { kind: "a", first: 1 }, { path: "", doc: true });
  await fireEvent.input(screen.getByLabelText("Second"), { target: { value: "2x" } });
  await fireEvent.input(screen.getByLabelText("Kind"), { target: { value: "b" } });
  await tick();
  expect((screen.getByLabelText("Second") as HTMLInputElement).value).toBe("2x");
});

test("a hidden editor drops what it couldn't read, so it never blocks Save", async () => {
  const r = renderField("row", row([{ name: "kind", type: "text" }, { name: "n", type: "number", admin: when("a") }]), { kind: "a" }, { path: "", doc: true });
  await fireEvent.input(screen.getByLabelText("N"), { target: { value: "abc" } });
  await fireEvent.blur(screen.getByLabelText("N"));
  expect([...r.invalid.keys()]).toEqual(["n"]);
  await fireEvent.input(screen.getByLabelText("Kind"), { target: { value: "b" } });
  await tick();
  expect([...r.invalid.keys()]).toEqual([]);
});

test("a field a condition hides isn't checked on save, nor anything in a hidden layout", () => {
  const schema: Field[] = [
    { name: "kind", type: "text" },
    { name: "title", type: "text", required: true, admin: when("a") },
    { type: "collapsible", label: "More", admin: when("a"), fields: [{ name: "note", type: "text", required: true }] },
    { name: "body", type: "text", required: true },
  ];
  const doc = { kind: "b" };
  const check = (f: Field, path: string) => clientCheck(f, (doc as Record<string, unknown>)[path], { draft: false });
  expect(failuresOf(whereConditionsHold(schema, doc), new Map(), check).map((e) => e.path)).toEqual(["body"]);
});

test("a sidebar whose every field a condition hides shows nothing", () => {
  const side: Field[] = [{ name: "a", type: "text", admin: { position: "sidebar", ...when("x") } }];
  expect(anyShown(side, { kind: "y" })).toBe(false);
  expect(anyShown(side, { kind: "x" })).toBe(true);
});
