<script lang="ts">
  // Where a result is announced politely (a save's): read out when it changes, without moving
  // focus. Clear it before the next result, so the same words are read again.
  let { text }: { text: string } = $props();
</script>

<p class="live" role="status">{text}</p>
