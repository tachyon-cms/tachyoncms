<script lang="ts">
  // FilePanel's two writes as plain buttons, for the edit screen's tests.
  let { onreplace, onedit }: { onreplace?: (f: File, opts: object) => unknown; onedit?: (edits: object, opts: object) => unknown } = $props();
</script>

<button type="button" onclick={() => onreplace?.(new File(["x"], "dog.png", { type: "image/png" }), { onProgress() {} })}>Stub replace</button>
<button type="button" onclick={() => onedit?.({ focalX: 10 }, { onHold() {} })}>Stub edit</button>
