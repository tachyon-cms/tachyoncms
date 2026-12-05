import { formContext } from "./props.ts";

/** Tells the form, while `problem` gives a message, that the entry at `path` can't be saved.
 * Call from a component's script. */
export function reportInvalid(path: () => string, problem: () => string) {
  const { invalid } = formContext();
  $effect(() => {
    const [p, m] = [path(), problem()];
    if (!m) return;
    invalid.set(p, m);
    return () => invalid.delete(p);
  });
}
