<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Schema } from "#lib/session.svelte.ts";

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // Access and Preview (D9): what's stored, read-only till the steps that edit them (R4, R5).
  // The draft carries both as loaded, so a save sends them back unchanged.
  let { schema, part }: { schema: Schema; part: string } = $props();
  const rules = $derived(
    Object.entries((schema.access ?? {}) as Obj)
      .filter(([, v]) => v !== undefined && v !== null)
      .map(([k]) => k),
  );
  // D9's line, either side of the rules, which are drawn as their keys.
  const line = $derived(t("builder.settings.typeRules", { rules: "\u0000" }).split("\u0000"));
  const admin = $derived((schema.admin ?? {}) as Obj);
  // Each preview option stored, by its key; any `preview` or `livePreview` counts as set.
  const previews = $derived(
    (["preview", "livePreview"] as const).flatMap((key) => {
      const v = admin[key];
      if (v === undefined || v === null) return [];
      if (!isObj(v)) return [{ key, url: "" }];
      const set = Object.entries(v).filter(([, x]) => x !== undefined && x !== null);
      return set.length ? set.map(([k, x]) => ({ key: `${key}.${k}`, url: typeof x === "string" ? x : "" })) : [{ key, url: "" }];
    }),
  );
</script>

{#if part === "access"}
  {#if rules.length}
    <p class="hint">
      {line[0]}{#each rules as r, i (r)}{#if i}{t("builder.settings.listSep")}{/if}<code>{r}</code>{/each}{line[1]}
    </p>
  {:else}
    <p class="hint">{t("builder.settings.admins")}</p>
  {/if}
{:else if previews.length}
  {#each previews as p (p.key)}<p class="hint"><code>{p.key}</code> {p.url}</p>{/each}
{:else}
  <p class="hint">{t("builder.settings.noPreview")}</p>
{/if}
