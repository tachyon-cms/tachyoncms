<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { docHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { errorText } from "#lib/session.svelte.ts";
  import Field from "./Field.svelte";
  import { formContext, type FieldProps } from "./props.ts";
  import { schemaOf } from "./relationship.ts";

  type Doc = { id: string } & Record<string, unknown>;
  type Joined = { docs: (Doc | string)[]; hasNextPage: boolean };

  // The documents whose link points here (D14 `join`): read only, a page at a time, the first
  // page as the form loaded it. A new document has none yet, so it shows nothing.
  let { field, path, value, errors, compact }: FieldProps = $props();
  const form = formContext();
  const slug = $derived(field.collection as string);
  const target = $derived(schemaOf(slug, form.schemas));
  const names = $derived(labelOf(target ?? { slug }));
  const dates = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });

  const joined = (v: unknown): Joined => {
    const j = v as Partial<Joined> | null;
    return { docs: Array.isArray(j?.docs) ? j.docs : [], hasNextPage: j?.hasNextPage === true };
  };
  let page = $state(1);
  let fetched = $state.raw<Joined | null>(null);
  let failed = $state<{ page: number; text: string } | null>(null);
  let busy = $state(false);
  const shown = $derived(page > 1 && fetched ? fetched : joined(value));

  async function go(n: number) {
    failed = null;
    if (n === 1) {
      [page, fetched] = [1, null];
      return;
    }
    busy = true;
    try {
      // The document read again with only this join, on page `n`.
      const doc = await form.read!({ depth: 1, select: { [path.split(".")[0]]: true }, joins: { [path]: { page: n } } });
      fetched = joined(path.split(".").reduce<unknown>((v, k) => (v as Record<string, unknown> | undefined)?.[k], doc));
      page = n;
    } catch (e) {
      failed = { page: n, text: errorText(e).text };
    } finally {
      busy = false;
    }
  }
</script>

{#if form.sample}
  <!-- A sample form has no document for anything to link to yet. -->
  <Field {field} {errors} readOnly {compact} layout="fieldset">
    <p class="hint">{form.sample.join(names.plural)}</p>
  </Field>
{:else if form.mode !== "create"}
  <Field {field} {errors} readOnly {compact} layout="fieldset">
    {#if shown.docs.length}
      <table aria-label={fieldLabel(field)}>
        <thead>
          <tr><th scope="col">{t("join.title")}</th><th scope="col">{t("list.column.updatedAt")}</th></tr>
        </thead>
        <tbody>
          {#each shown.docs as d (typeof d === "string" ? d : d.id)}
            <tr>
              {#if typeof d === "string"}
                <td>{t("relationship.noAccess")}</td><td></td>
              {:else}
                <td><a href={docHref(slug, d.id)}>{target ? titleOf(target, d) : d.id}</a></td>
                <td>{typeof d.updatedAt === "string" ? dates.format(new Date(d.updatedAt)) : ""}</td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="hint">{t("join.empty", { label: names.plural })}</p>
    {/if}
    {#if page > 1 || shown.hasNextPage}
      <div class="pages">
        <button type="button" disabled={page === 1 || busy} onclick={() => go(page - 1)}>{t("list.previous")}</button>
        <span>{t("join.page", { page })}</span>
        <button type="button" disabled={!shown.hasNextPage || busy} onclick={() => go(page + 1)}>{t("list.next")}</button>
      </div>
    {/if}
    {#if failed}
      {@const again = failed.page}
      <p class="field-error" role="alert">
        {t("join.failed", { page: again, detail: failed.text })}
        <button type="button" class="link" onclick={() => go(again)}>{t("errors.retry")}</button>
      </p>
    {/if}
  </Field>
{/if}

<style>
  table {
    width: 100%;
    border-collapse: collapse;
    border: 1px solid var(--c-line);
    background: var(--c-surface);
  }
  th,
  td {
    padding: 0.5rem 0.75rem;
    border-bottom: 1px solid var(--c-line);
    text-align: left;
    overflow-wrap: anywhere;
  }
  th {
    font-weight: 600;
    color: var(--c-muted);
    font-size: 0.8125rem;
  }
  td:last-child,
  th:last-child {
    width: 12rem;
    color: var(--c-muted);
  }
  .pages {
    display: flex;
    align-items: center;
    gap: 0.75rem;
    margin-top: 0.5rem;
  }
  .pages button {
    min-height: 2rem;
    padding: 0 0.75rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    background: var(--c-surface);
    color: var(--c-text);
  }
  .pages button:disabled {
    cursor: not-allowed;
    opacity: 0.5;
  }
  .link {
    min-height: 1.5rem;
    margin-left: 0.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  @media (width < 600px) {
    td:last-child,
    th:last-child {
      width: auto;
    }
  }
</style>
