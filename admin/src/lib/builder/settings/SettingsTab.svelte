<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  import { checkSchema } from "../checks.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "../options/Check.svelte";
  import { inSentence } from "../types.ts";
  import Editing from "./Editing.svelte";
  import ListScreen from "./ListScreen.svelte";
  import Names from "./Names.svelte";
  import ReadOnly from "./ReadOnly.svelte";
  import UrlSetting from "./UrlSetting.svelte";
  import WhenLinked from "./WhenLinked.svelte";

  // The Settings tab (D9): the content type's own options, in D9's order, each section only
  // for the kinds that take it. Users get Names (read-only) and List screen; a shared block
  // only Names.
  // `focusOn`: a check's path whose control takes focus once drawn (D17), from the error
  // summary; `onfocused` says it's done.
  let {
    draft,
    world,
    focusOn = null,
    onfocused,
  }: { draft: Draft; world: SchemaEntry[]; focusOn?: string | null; onfocused?: () => void } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const users = $derived(s.slug === "users");
  const kind = $derived(s.kind ?? "collection");
  const collection = $derived(kind === "collection" && !users);
  // The client checks (D14), each shown at the control that writes its path.
  const checks = $derived(checkSchema(s, world));
  const errorsAt = (path: string | null, rule?: string) =>
    checks.filter((e) => (path !== null && (e.path === path || e.path.startsWith(`${path}.`))) || e.rule === rule).map((e) => e.message);
  const sections = $derived(
    [
      { id: "names", title: t("builder.settings.names") },
      kind !== "block" && !users && { id: "editing", title: t("builder.settings.editing") },
      kind !== "block" && { id: "list", title: t("builder.settings.listScreen") },
      collection && { id: "url", title: t("builder.settings.permalink") },
      collection && { id: "linked", title: t("builder.settings.whenLinked") },
      collection && s.slug !== "folders" && { id: "folders", title: t("builder.settings.folders") },
      kind !== "block" && !users && { id: "access", title: t("builder.settings.access") },
      kind !== "block" && !users && { id: "preview", title: t("builder.settings.previewPane") },
    ].filter((x) => !!x),
  );
  const folders = $derived(errorsAt("folders"));

  // Each control's id is `setting-<path>`: the path's own, else the nearest one above it
  // (`admin.defaultColumns.1` is the Columns group).
  $effect(() => {
    const path = focusOn;
    if (path === null) return;
    void tick().then(() => {
      const steps = path.split(".");
      for (let n = steps.length; n > 0; n--) {
        const el = document.getElementById(`setting-${steps.slice(0, n).join(".")}`);
        if (el) {
          el.focus();
          break;
        }
      }
      onfocused?.();
    });
  });
</script>

{#each sections as section (section.id)}
  <div class="section">
    <h2 id="{uid}-{section.id}">{section.title}</h2>
    <div>
      {#if section.id === "names"}
        <Names {draft} {world} readOnly={users} />
      {:else if section.id === "editing"}
        <Editing {draft} {errorsAt} />
      {:else if section.id === "list"}
        <ListScreen {draft} {world} {errorsAt} />
      {:else if section.id === "url"}
        <UrlSetting {draft} label={section.title} errors={errorsAt("url")} />
      {:else if section.id === "linked"}
        <WhenLinked {draft} errors={errorsAt("defaultPopulate")} />
      {:else if section.id === "folders"}
        <Check
          id="setting-folders"
          label={t("builder.settings.inFolders", { plural: inSentence(labelOf(s).plural) })}
          checked={s.folders === true}
          describedby={folders.length ? `${uid}-folders` : undefined}
          onchange={(on) => draft.set(s, "folders", on || undefined)}
        />
        {#if folders.length}<p class="field-error" id="{uid}-folders">{folders.join(" ")}</p>{/if}
      {:else}
        <ReadOnly schema={s} part={section.id} />
      {/if}
    </div>
  </div>
{/each}
