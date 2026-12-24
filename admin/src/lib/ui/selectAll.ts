/** An attachment: a field holding something to copy (a key, a temporary password) is all
 * selected when focused, so a screen reader reads it and Ctrl+C copies it (D22). Safari drops a
 * selection made in `focus` (and a click's mouseup clears it), so it's made again a frame later,
 * and the mouseup that focused the field is kept from clearing it. */
export function selectAll(el: HTMLInputElement): () => void {
  let fresh = false;
  const focus = () => {
    fresh = true;
    el.select();
    requestAnimationFrame(() => el.setSelectionRange(0, el.value.length));
  };
  const up = (e: MouseEvent) => {
    if (fresh) e.preventDefault();
    fresh = false;
  };
  el.addEventListener("focus", focus);
  el.addEventListener("mouseup", up);
  return () => {
    el.removeEventListener("focus", focus);
    el.removeEventListener("mouseup", up);
  };
}
