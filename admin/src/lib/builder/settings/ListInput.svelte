<script lang="ts">
  import { untrack } from "svelte";

  // A comma-separated list typed as text: what's typed stays while it reads as what's stored,
  // so a trailing ", " isn't wiped mid-word; a value from elsewhere (an undo) replaces it.
  let { id, label, list, onwrite }: { id?: string; label: string; list: string[]; onwrite: (list: string[]) => void } = $props();
  const read = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean);
  let text = $state(untrack(() => list.join(", ")));
  $effect(() => {
    const now = list.join("\n");
    untrack(() => {
      if (read(text).join("\n") !== now) text = list.join(", ");
    });
  });
</script>

<label>{label}<input {id} type="text" bind:value={text} oninput={() => onwrite(read(text))} /></label>
