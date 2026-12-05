<script lang="ts">
  import { goto } from "$app/navigation";
  import type { ResolvedPathname } from "$app/types";
  import { t } from "#lib/i18n/t.ts";

  let {
    total,
    page,
    limit,
    limits,
    href,
  }: {
    total: number;
    page: number;
    limit: number;
    limits: number[];
    /** The address of page `page` at `limit` a page. */
    href: (page: number, limit: number) => ResolvedPathname;
  } = $props();

  const pages = $derived(Math.max(1, Math.ceil(total / limit)));
  const numbers = new Intl.NumberFormat("en");
  // A limit from the address that isn't offered still shows as chosen.
  const sizes = $derived(limits.includes(limit) ? limits : [...limits, limit].sort((a, b) => a - b));

  function jump(e: SubmitEvent) {
    e.preventDefault();
    const n = Number(new FormData(e.currentTarget as HTMLFormElement).get("page"));
    if (Number.isInteger(n)) void goto(href(Math.min(Math.max(n, 1), pages), limit), { reset: false });
  }
</script>

<div class="pager">
  <p class="total">{t("list.items", { count: total })}</p>
  <form onsubmit={jump}>
    {#if page > 1}
      <a data-sveltekit-reset="false" href={href(page - 1, limit)} aria-label={t("list.previous")}>‹</a>
    {/if}
    <label for="pager-page">{t("list.page")}</label>
    <input id="pager-page" name="page" type="number" min="1" max={pages} value={page} />
    <span>{t("list.of", { pages: numbers.format(pages) })}</span>
    {#if page < pages}
      <a data-sveltekit-reset="false" href={href(page + 1, limit)} aria-label={t("list.next")}>›</a>
    {/if}
  </form>
  <div class="size">
    <label for="pager-limit">{t("list.show")}</label>
    <select id="pager-limit" value={limit} onchange={(e) => goto(href(1, Number(e.currentTarget.value)), { reset: false })}>
      {#each sizes as n (n)}<option value={n}>{n}</option>{/each}
    </select>
    <span>{t("list.perPage")}</span>
  </div>
</div>

<style>
  .pager {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: center;
    margin-top: 0.75rem;
  }
  .total {
    margin: 0 auto 0 0;
  }
  form,
  .size {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }
  label {
    margin: 0;
    font-weight: 400;
  }
  input {
    width: 4.5rem;
  }
  select {
    width: auto;
  }
  a {
    display: inline-grid;
    place-items: center;
    min-width: 2.5rem;
    min-height: 2.5rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    font-size: 1.25rem;
    text-decoration: none;
  }
</style>
