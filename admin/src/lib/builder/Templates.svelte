<script lang="ts">
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  import Starter from "#lib/setup/Starter.svelte";
  import { andList, templateName } from "#lib/setup/starter.ts";
  import { clashes, TEMPLATES, type Template } from "#lib/setup/templates.ts";
  import Dialog from "#lib/ui/Dialog.svelte";

  // D4: the three starter templates, each with what it adds. One whose slugs already exist has
  // no Add and says why (R23); Add applies the template here, as setup does. `onclose` hears
  // whether anything was made.
  let { schemas, onclose }: { schemas: SchemaEntry[]; onclose: (changed: boolean) => void } = $props();
  const uid = $props.id();
  let chosen = $state<Template>();
</script>

<Dialog title={t("builder.templates.open")} wide>
  {#if chosen}
    <Starter template={chosen} existing={schemas}>
      {#snippet children(r)}
        <div class="buttons">
          <button type="button" class="primary" onclick={() => onclose(r.made.length > 0)}>{t("builder.templates.close")}</button>
        </div>
      {/snippet}
    </Starter>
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
