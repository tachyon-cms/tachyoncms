<script lang="ts">
  // A section loading (spec D20): grey rows where its table will be, and `label` in words for a
  // screen reader. Still, so reduced motion needs nothing.
  let { label, rows = 3 }: { label: string; rows?: number } = $props();
</script>

<div class="skeleton" aria-busy="true">
  <span class="vh">{label}</span>
  <div aria-hidden="true">
    {#each { length: rows }, i (i)}<span class="bar"></span>{/each}
  </div>
</div>

<style>
  .skeleton div {
    display: grid;
    gap: 0.75rem;
    padding: 0.75rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
  }
  .bar {
    height: 1rem;
    border-radius: 4px;
    background: var(--c-line);
  }
</style>
