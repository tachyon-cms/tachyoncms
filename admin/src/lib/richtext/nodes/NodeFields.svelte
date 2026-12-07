<script lang="ts">
  import { setContext, untrack } from "svelte";
  import RowFields from "#lib/fields/RowFields.svelte";
  import { FORM, formContext, listsHere } from "#lib/fields/props.ts";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { nameAt } from "#lib/form/conditions.ts";
  import type { Field } from "#lib/session.svelte.ts";

  type Obj = Record<string, unknown>;

  // A block or upload node's own fields (D17), drawn by the form's editors at
  // `{field}.content.N.attrs.fields`, so the server's errors there land on them. What's typed
  // goes into the node only on an edit the form is told of: drawing them changes nothing.
  let {
    fields,
    value,
    path,
    base,
    readOnly,
    onchange,
  }: { fields: Field[]; value: unknown; path: string; base: string; readOnly: boolean; onchange: (fields: Obj) => void } = $props();

  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
  const copy = (v: unknown): Obj => (isObj(v) ? ($state.snapshot(v) as Obj) : {});
  // An empty group is what an editor sets up to write into, not a value.
  const prune = (v: unknown): unknown =>
    Array.isArray(v)
      ? v.map(prune)
      : isObj(v)
        ? Object.fromEntries(Object.entries(v).flatMap(([k, x]) => (isObj(x) && !Object.keys(x).length ? [] : [[k, prune(x)]])))
        : v;
  const key = (v: unknown) => canonicalJson(prune(copy(v)));

  let held = $state(copy(untrack(() => value)));
  // A new value from the document (an undo, a reload) replaces what's drawn.
  $effect(() => {
    const incoming = value;
    untrack(() => {
      if (key(incoming) !== key(held)) held = copy(incoming);
    });
  });

  const form = formContext();
  const lists = listsHere();
  // The form's context, but each edit is written into the node first. Its other keys read
  // through to the form's own, live.
  setContext(
    FORM,
    Object.create(form, {
      edited: {
        value: (p: string) => {
          const now = copy(held);
          if (key(now) !== key(value)) onchange(now);
          form.edited?.(p);
        },
      },
    }),
  );
</script>

<RowFields {fields} value={held} {path} name={nameAt(base, lists())} {readOnly} />
