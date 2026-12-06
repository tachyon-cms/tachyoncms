// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import DocFooter from "./DocFooter.svelte";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const ID = "0193a5b2-7c1d-7000-8000-00000000000a";
const clipboard = (writeText: () => Promise<void>) => vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });

test("Copy puts the ID on the clipboard and says so", async () => {
  const writeText = vi.fn(async () => {});
  clipboard(writeText);
  render(DocFooter, { props: { id: ID, apiUrl: `/api/pages/${ID}?draft=true` } });
  await fireEvent.click(screen.getByRole("button", { name: "Copy ID" }));
  expect(writeText).toHaveBeenCalledWith(ID);
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Copied."));
  const link = screen.getByRole("link", { name: "API URL" });
  expect([link.getAttribute("href"), link.getAttribute("target"), link.getAttribute("rel")]).toEqual([
    `/api/pages/${ID}?draft=true`,
    "_blank",
    "noopener noreferrer",
  ]);
});

test("a refused copy says how to copy it by hand", async () => {
  clipboard(async () => {
    throw new DOMException("denied", "NotAllowedError");
  });
  render(DocFooter, { props: { id: ID, apiUrl: null } });
  await fireEvent.click(screen.getByRole("button", { name: "Copy ID" }));
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Couldn't copy. Select the ID and copy it."));
  expect(screen.queryByRole("link")).toBeNull();
});
