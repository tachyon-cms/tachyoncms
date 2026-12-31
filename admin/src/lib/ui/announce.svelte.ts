// The polite live region every info Banner speaks through. The layout keeps it mounted: some
// screen readers skip a live region that is inserted already filled, as a banner's would be.
export const said = $state({ text: "" });

let pending: string[] = [];
// What the region holds now, banner by banner.
let shown: string[] = [];
let timer: ReturnType<typeof setTimeout> | undefined;

/** Read `text` out politely; banners that show at once are read together, in order. Returns
 * what takes it back, for when the banner goes. */
export function announce(text: string): () => void {
  pending.push(text);
  if (!timer) {
    // Cleared first, so the same words are read again.
    said.text = "";
    shown = [];
    timer = setTimeout(() => {
      said.text = pending.join(" ");
      shown = pending;
      pending = [];
      timer = undefined;
    });
  }
  return () => {
    pending = pending.filter((p) => p !== text);
    const left = shown.filter((p) => p !== text);
    // Emptied only once every banner it reads is gone: rewriting it would read the rest again.
    if (left.length !== shown.length && !left.length) said.text = "";
    shown = left;
  };
}
