<script lang="ts">
  import "./text.ts";
  import { tick } from "svelte";
  import { request } from "#lib/api/client.ts";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Starter from "#lib/setup/Starter.svelte";
  import { andList, templateName } from "#lib/setup/starter.ts";
  import { clashes, TEMPLATES, type Template } from "#lib/setup/templates.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Dialog from "#lib/ui/Dialog.svelte";

  // D4: the three starter templates, each with what it adds. One whose slugs already exist has
  // no Add and says why (R23); Add applies the template here, as setup does. `onclose` hears
  // whether anything was made. The schemas are read fresh on opening, so the clash check
  // sees types made in another tab since the list loaded.
  let { onclose }: { onclose: (changed: boolean) => void } = $props();
  const uid = $props.id();
  let chosen = $state<Template>();
  let schemas = $state<SchemaEntry[]>();
  let failed = $state<Problem>();
  let box = $state<HTMLElement>();

  async function load() {
    failed = undefined;
    try {
      schemas = (await request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections")).docs;
    } catch (e) {
      failed = errorText(e);
    }
    // What had focus (the checking line's Close, or Try again) was swapped out: focus goes to
    // the first template's Add, or to Try again, never to the page behind.
    await tick();
    if (!box?.contains(document.activeElement)) (box?.querySelector<HTMLElement>("button.primary") ?? box?.querySelector("button"))?.focus();
  }
  void load();
</script>

<Dialog title={t("builder.templates.open")} wide>
  <div bind:this={box}>
    {#if chosen}
      <Starter template={chosen} existing={schemas}>
        {#snippet children(r)}
          <div class="buttons">
            <button type="button" class="primary" onclick={() => onclose(r.made.length > 0)}>{t("builder.templates.close")}</button>
          </div>
        {/snippet}
      </Starter>
    {:else if failed}
      <Banner text={failed.text} requestId={failed.requestId} />
      <div class="buttons">
        <button type="button" onclick={() => onclose(false)}>{t("builder.templates.close")}</button>
        <button type="button" class="primary" onclick={load}>{t("errors.retry")}</button>
      </div>
    {:else if !schemas}
      <p role="status">{t("builder.templates.checking")}</p>
      <div class="buttons">
        <button type="button" onclick={() => onclose(false)}>{t("builder.templates.close")}</button>
      </div>
    {:else}
      <div class="list">
        {#each TEMPLATES as template (template.id)}
          {@const name = templateName(template.id)}
          {@const taken = clashes(template, schemas)}
          <div class="template" role="group" aria-labelledby="{uid}-{template.id}">
            <div>
              <h3 id="{uid}-{template.id}">{name}</h3>
              <p>{t("builder.templates.adds", { list: andList(template.entries.map((e) => labelOf(e).plural)) })}</p>
              {#if taken.length}<p class="refused">{t("starter.refused", { name, list: andList(taken) })}</p>{/if}
            </div>
            {#if !taken.length}
              <button type="button" aria-label={t("builder.templates.add", { name })} onclick={() => (chosen = template)}>
                {t("builder.templates.addShort")}
              </button>
            {/if}
          </div>
        {/each}
      </div>
      <div class="buttons">
        <button type="button" onclick={() => onclose(false)}>{t("builder.templates.close")}</button>
      </div>
    {/if}
  </div>
</Dialog>

<style>
  .list {
    display: grid;
    gap: 0.5rem;
  }
  /* The setup wizard's choice tiles, so a template looks the same in both places. */
  .template {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem;
    align-items: center;
    justify-content: space-between;
    padding: 0.75rem 0.875rem;
    border: 1px solid var(--c-border);
    border-radius: 6px;
  }
  .template > div {
    flex: 1 1 18rem;
    min-width: 0;
  }
  h3 {
    margin: 0 0 0.25rem;
    font-size: 1rem;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .refused {
    margin-top: 0.5rem;
    color: var(--c-muted);
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
