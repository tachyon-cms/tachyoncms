<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Schema } from "#lib/session.svelte.ts";

  type Obj = Record<string, unknown>;

  // Access and Preview (D9): what's stored, read-only till the steps that edit them (R4, R5).
  // The draft carries both as loaded, so a save sends them back unchanged.
  let { schema, part }: { schema: Schema; part: string } = $props();
  const rules = $derived(
    Object.entries((schema.access ?? {}) as Obj)
      .filter(([, v]) => v !== undefined && v !== null)
      .map(([k]) => k)
      .join(", "),
  );
  const admin = $derived((schema.admin ?? {}) as Obj);
  const urls = $derived(
    [(admin.preview as Obj | undefined)?.url, (admin.preview as Obj | undefined)?.shareUrl, (admin.livePreview as Obj | undefined)?.url].filter(
      (u): u is string => typeof u === "string",
    ),
  );
</script>

{#if part === "access"}
  {#if rules}<p class="hint">{t("builder.settings.typeRules", { rules })}</p>{/if}
  <p class="hint">{t("builder.settings.admins")}</p>
{:else if urls.length}
  <p class="hint">{#each urls as u, i (i)}{#if i}, {/if}<code>{u}</code>{/each}</p>
{:else}
  <p class="hint">{t("builder.settings.noPreview")}</p>
{/if}
