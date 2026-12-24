<script lang="ts">
  // A section loading (spec D20): grey rows where its table will be, and `label` in words for a
  // screen reader. Still, so reduced motion needs nothing. Its rules are in forms.css, so it
  // adds no stylesheet of its own.
  let { label, rows = 3 }: { label: string; rows?: number } = $props();
</script>

<div aria-busy="true">
  <span class="vh">{label}</span>
  <div class="skeleton-bars" aria-hidden="true">
    {#each { length: rows }, i (i)}<span class="skeleton-bar"></span>{/each}
  </div>
</div>

