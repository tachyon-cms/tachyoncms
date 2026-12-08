<script lang="ts">
  import "./text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { builder } from "./context.ts";
  import type { Draft } from "./draft.svelte.ts";
  import { targets, type Target } from "./moves.ts";

  // "Move to…" (D6): the places in the field's own data level, by container, then those in
  // another, which start it empty and ask first.
  let { draft, field, label, onpick, onclose }: { draft: Draft; field: Field; label: string; onpick: (to: Target) => void; onclose: () => void } =
    $props();
  const b = builder();
  const uid = $props.id();

  const found = $derived(targets(draft.schema, field));
  /** Targets grouped by the list they're in, in document order. */
  const byList = (ts: Target[]) =>
    ts.reduce<{ name: string; items: Target[] }[]>((out, x) => {
      const last = out.at(-1);
      if (last && last.items[0].list === x.list) last.items.push(x);
      else out.push({ name: x.in || b.name, items: [x] });
      return out;
    }, []);
  const groups = $derived({ same: byList(found.same), other: byList(found.other) });
  let asking = $state<{ to: Target; id: string } | null>(null);
  let places = $state<HTMLElement>();
  let anyway = $state<HTMLButtonElement>();
  // Asking, focus is on the answer; back from it, on the place picked.
  async function ask(to: Target, id: string) {
    asking = { to, id };
    await tick();
    anyway?.focus();
  }
  async function back() {
    const id = asking?.id;
    asking = null;
    await tick();
    places?.querySelector<HTMLElement>(`[data-id="${id}"]`)?.focus();
  }
</script>

<Dialog title={t("builder.moveTo")}>
  {#if asking}
    <p>{t("builder.moveTo.empty", { label, where: asking.to.in || b.name })}</p>
    <div class="buttons">
      <button type="button" onclick={back}>{t("session.cancel")}</button>
      <button type="button" class="primary" bind:this={anyway} onclick={() => onpick(asking!.to)}>{t("builder.moveTo.anyway")}</button>
    </div>
  {/if}
  <div class="places" bind:this={places} hidden={!!asking}>
      {#each groups.same as g, i (i)}
        <section aria-labelledby="{uid}-s{i}">
          <h3 id="{uid}-s{i}">{g.name}</h3>
          <ul>
            {#each g.items as x, j (j)}<li><button type="button" class="place" onclick={() => onpick(x)}>{x.label}</button></li>{/each}
          </ul>
        </section>
      {/each}
      {#if groups.other.length}
        <section class="empty" aria-labelledby="{uid}-o">
          <h3 id="{uid}-o">{t("builder.moveTo.other")}</h3>
          {#each groups.other as g, i (i)}
            <section aria-labelledby="{uid}-o{i}">
              <h4 id="{uid}-o{i}">{g.name}</h4>
              <ul>
                {#each g.items as x, j (j)}
                  <li><button type="button" class="place" data-id="o{i}-{j}" onclick={() => ask(x, `o${i}-${j}`)}>{x.label}</button></li>
                {/each}
              </ul>
            </section>
          {/each}
        </section>
      {/if}
  </div>
  {#if !asking}
    <div class="buttons">
      <button type="button" onclick={onclose}>{t("session.cancel")}</button>
    </div>
  {/if}
</Dialog>

<style>
  .places {
    max-height: min(60vh, 32rem);
    overflow-y: auto;
  }
  h3,
  h4 {
    margin: 0.75rem 0 0.25rem;
    font-size: 0.9375rem;
    overflow-wrap: anywhere;
  }
  .empty {
    margin-top: 1rem;
    padding-top: 0.25rem;
    border-top: 1px solid var(--c-line);
  }
  .empty > h3 {
    color: var(--c-muted);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .place {
    display: block;
    width: 100%;
    min-height: 2rem;
    padding: 0.25rem 0.5rem;
    border: 0;
    border-radius: 4px;
    background: none;
    color: var(--c-text);
    text-align: left;
    overflow-wrap: anywhere;
  }
  .place:hover {
    background: var(--c-bg);
  }
  p {
    margin: 0;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
