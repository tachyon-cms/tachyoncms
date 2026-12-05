<script lang="ts">
  // Where a result is announced politely (a save's): read out when it changes, without moving
  // focus. Clear it before the next result, so the same words are read again.
  let { text }: { text: string } = $props();
</script>

<p role="status">{text}</p>

<style>
  p {
    margin: 0;
    color: var(--c-ok);
  }
</style>
