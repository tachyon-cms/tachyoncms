// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { createRawSnippet } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { said } from "#lib/ui/announce.svelte.ts";
import Banner from "./Banner.svelte";

const button = createRawSnippet(() => ({ render: () => "<button>Undo</button>" }));

beforeEach(() => (said.text = ""));
afterEach(cleanup);

test("an info banner is read out through the region, without a role of its own", async () => {
  const { container } = render(Banner, { props: { tone: "info", text: "Moved `posts` to the Trash.", children: button } });
  await vi.waitFor(() => expect(said.text).toBe("Moved posts to the Trash."));
  expect(container.querySelector("[role]")).toBeNull();
  // Its controls are beside what is read out, not in it.
  expect(screen.getByRole("button", { name: "Undo" })).toBeTruthy();
});

test("the same words are read again: cleared, then set", async () => {
  render(Banner, { props: { tone: "info", text: "Saved." } });
  await vi.waitFor(() => expect(said.text).toBe("Saved."));
  cleanup();
  render(Banner, { props: { tone: "info", text: "Saved." } });
  expect(said.text).toBe("");
  await vi.waitFor(() => expect(said.text).toBe("Saved."));
});

test("banners that show at once are read together", async () => {
  render(Banner, { props: { tone: "info", text: "One." } });
  render(Banner, { props: { tone: "info", text: "Two." } });
  await vi.waitFor(() => expect(said.text).toBe("One. Two."));
});

test("banners read together leave the region once both are gone", async () => {
  const one = render(Banner, { props: { tone: "info", text: "One." } });
  render(Banner, { props: { tone: "info", text: "Two." } });
  await vi.waitFor(() => expect(said.text).toBe("One. Two."));
  one.unmount();
  expect(said.text).toBe("One. Two.");
  cleanup();
  expect(said.text).toBe("");
});

test("a banner gone before it is read is not read, and leaves the region empty", async () => {
  render(Banner, { props: { tone: "info", text: "Gone." } });
  cleanup();
  await new Promise((r) => setTimeout(r, 10));
  expect(said.text).toBe("");
  render(Banner, { props: { tone: "info", text: "Here." } });
  await vi.waitFor(() => expect(said.text).toBe("Here."));
  cleanup();
  expect(said.text).toBe("");
});

test("a warn banner is read out too, its controls outside", async () => {
  const { container } = render(Banner, { props: { tone: "warn", text: "2 jobs failed.", children: button } });
  await vi.waitFor(() => expect(said.text).toBe("2 jobs failed."));
  expect(container.querySelector("[role]")).toBeNull();
});

test("an error banner keeps role=alert and is not sent to the region", async () => {
  render(Banner, { props: { text: "It broke." } });
  expect(screen.getByRole("alert").textContent).toContain("It broke.");
  await new Promise((r) => setTimeout(r, 10));
  expect(said.text).toBe("");
});

test("live={false} reads nothing out", async () => {
  const { container } = render(Banner, { props: { tone: "info", live: false, text: "Said elsewhere." } });
  await new Promise((r) => setTimeout(r, 10));
  expect(said.text).toBe("");
  expect(container.querySelector("[role]")).toBeNull();
});
