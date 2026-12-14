<script lang="ts">
  import "#lib/builder/text.ts";
  import "#lib/builder/delete-text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  import { checkSchema } from "../checks.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { FOLDERS } from "#lib/list/folders.ts";
  import Check from "../options/Check.svelte";
  import { inSentence, sectionIds, sectionOf, sectionTitle } from "../types.ts";
  import Danger from "./Danger.svelte";
  import Editing from "./Editing.svelte";
  import Files from "./Files.svelte";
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
    onentry,
  }: {
    draft: Draft;
    world: SchemaEntry[];
    focusOn?: string | null;
    onfocused?: () => void;
    /** The stored entry the draft now stands on, as the delete dialog's Reload takes theirs. */
    onentry: (entry: SchemaEntry) => void;
  } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const users = $derived(s.slug === "users");
  // The client checks (D14), each shown at the control that writes its path.
  const checks = $derived(checkSchema(s, world));
  const errorsAt = (path: string | null, rule?: string) =>
    checks.filter((e) => (path !== null && (e.path === path || e.path.startsWith(`${path}.`))) || e.rule === rule).map((e) => e.message);
  const sections = $derived(sectionIds(s).map((id) => ({ id, title: sectionTitle(id) })));
  const folders = $derived(errorsAt("folders"));
  // Deleting (D16): only a stored type, and never the built-in users or folders.
  const deletable = $derived(!!draft.baseline && !users && s.slug !== FOLDERS);

  // Each control's id is `setting-<path>`: the path's own, else the nearest one above it
  // (`admin.defaultColumns.1` is the Columns group).
  $effect(() => {
    const path = focusOn;
    if (path === null) return;
    void tick().then(() => {
      const steps = path.split(".");
      // Else its section, which every path a check reports here has.
      const ids = [...steps.map((_, i) => `setting-${steps.slice(0, steps.length - i).join(".")}`), `setting-section-${sectionOf(path)}`];
      for (const id of ids) {
        const el = document.getElementById(id);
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
  <div class="section" id="setting-section-{section.id}" tabindex="-1" role="group" aria-label={section.title}>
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
      {:else if section.id === "files"}
        <Files {draft} {world} {errorsAt} />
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
{#if deletable}
  <div class="section" role="group" aria-labelledby="{uid}-danger">
    <h2 id="{uid}-danger">{t("builder.delete.zone")}</h2>
    <div><Danger {draft} {world} {onentry} /></div>
  </div>
{/if}
