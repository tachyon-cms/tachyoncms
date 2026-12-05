<script lang="ts">
  import Field from "./Field.svelte";
  import { optionsOf, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const options = $derived(optionsOf(field));
</script>

<Field {field} {errors} {readOnly} {compact} layout="fieldset" role="radiogroup">
  {#snippet children(a)}
    <ul class="checks">
      {#each options as o, i (o.value)}
        <li>
          <!-- Read-only stays focusable, so a click is refused rather than the radio disabled. -->
          <input
            id="{a.id}-{i}"
            type="radio"
            name={a.id}
            value={o.value}
            checked={o.value === value}
            onclick={(e) => readOnly && e.preventDefault()}
            onchange={() => (value = o.value)}
          />
          <label for="{a.id}-{i}">{o.label}</label>
        </li>
      {/each}
    </ul>
  {/snippet}
</Field>

<style>
  .checks {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .checks li {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    min-height: 2rem;
  }
  .checks input {
    width: 1.25rem;
    height: 1.25rem;
    margin: 0;
  }
  .checks label {
    margin: 0;
    font-weight: 400;
  }
</style>
