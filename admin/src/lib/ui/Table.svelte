<script lang="ts" module>
  import type { ResolvedPathname } from "$app/types";

  /** A header: its text, and for a sortable one the link that sorts by it and its state. */
  export type Column = { key: string; label: string; href?: ResolvedPathname; sort?: "ascending" | "descending" };
</script>

<script lang="ts" generics="T">
  import type { Snippet } from "svelte";

  let {
    label,
    columns,
    rows,
    key,
    row,
    lead,
    caption,
  }: {
    label: string;
    /** A visible title, which then names the table too. */
    caption?: string;
    columns: Column[];
    rows: T[];
    key: (r: T) => string;
    row: Snippet<[T]>;
    /** A first header cell before the columns, such as the page's checkbox. */
    lead?: Snippet;
  } = $props();
  const uid = $props.id();

  /** Whether the table is wider than its box, so the box scrolls sideways. */
  let scrolls = $state(false);
  // The table can widen inside a box that keeps its size, so both are watched.
  const watch = (box: HTMLElement) => {
    if (typeof ResizeObserver === "undefined") return;
    const measure = new ResizeObserver(() => (scrolls = box.scrollWidth > box.clientWidth));
    measure.observe(box);
    measure.observe(box.firstElementChild!);
    return () => measure.disconnect();
  };
</script>

<!-- A wide table scrolls inside its own box, so the page itself still reflows at 320 px; the box
     takes focus then, so the keyboard can scroll it, and only then: a box that doesn't scroll is a
     stop that does nothing, and one taller than the window has its top under the sticky bar. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<!-- With a caption, the region takes its name from it, so it isn't said twice. -->
<div class="scroll" role="region" aria-label={caption ? undefined : label} aria-labelledby={caption ? `${uid}-caption` : undefined} tabindex={scrolls ? 0 : undefined} {@attach watch}>
  <table>
    {#if caption}<caption id="{uid}-caption">{caption}</caption>{/if}
    <thead>
      <tr>
        {#if lead}<th scope="col" class="lead">{@render lead()}</th>{/if}
        {#each columns as c (c.key)}
          <th scope="col" aria-sort={c.sort}>
            {#if c.href}
              <a href={c.href} data-sveltekit-reset="false">
                {c.label}<span aria-hidden="true" class="arrow">{c.sort === "ascending" ? "▲" : c.sort === "descending" ? "▼" : ""}</span>
              </a>
            {:else}
              {c.label}
            {/if}
          </th>
        {/each}
      </tr>
    </thead>
    <tbody>
      {#each rows as r (key(r))}
        <tr>{@render row(r)}</tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  /* Positioned, so a row's hidden words (.vh, absolute) scroll with it, not widen the page. */
  .scroll {
    position: relative;
    overflow-x: auto;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  caption {
    padding: 0.5rem 0.75rem;
    text-align: left;
    font-weight: 600;
    border-bottom: 1px solid var(--c-line);
  }
  /* The table's own headers, and a row's own (`<th scope="row">` in a row snippet). */
  tr :global(th) {
    text-align: left;
    font-weight: 600;
  }
  thead th {
    white-space: nowrap;
  }
  tr :global(:is(th, td)) {
    padding: 0.5rem 0.75rem;
    border-bottom: 1px solid var(--c-line);
    vertical-align: top;
  }
  /* A long unbroken value (a name, an email, a pasted string) wraps instead of widening the
     table past the screen, which would make the table a scroll box focus can land in. */
  tbody :global(:is(th, td)) {
    overflow-wrap: anywhere;
  }
  .lead {
    width: 1.5rem;
  }
  tbody tr:last-child :global(:is(th, td)) {
    border-bottom: 0;
  }
  th a {
    display: inline-flex;
    gap: 0.25rem;
    align-items: center;
    min-height: 1.5rem;
    color: inherit;
  }
  .arrow {
    font-size: 0.75rem;
  }
</style>
