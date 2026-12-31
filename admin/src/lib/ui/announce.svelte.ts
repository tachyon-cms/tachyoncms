// The polite live region every info Banner speaks through. The layout keeps it mounted: some
// screen readers skip a live region that is inserted already filled, as a banner's would be.
export const said = $state({ text: "" });

let pending: string[] = [];
let timer: ReturnType<typeof setTimeout> | undefined;

/** Read `text` out politely; banners that show at once are read together, in order. Returns
 * what takes it back, for when the banner goes. */
export function announce(text: string): () => void {
  pending.push(text);
  if (!timer) {
    // Cleared first, so the same words are read again.
    said.text = "";
    timer = setTimeout(() => {
      said.text = pending.join(" ");
      pending = [];
      timer = undefined;
    });
  }
  return () => {
    pending = pending.filter((p) => p !== text);
    if (said.text === text) said.text = "";
  };
}
