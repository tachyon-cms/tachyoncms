<script lang="ts">
  let {
    id,
    label,
    checked,
    value,
    disabled,
    describedby,
    onchange,
  }: { id?: string; label: string; checked: boolean; value?: string; disabled?: boolean; describedby?: string; onchange: (on: boolean) => void } = $props();
</script>

<label class="check"><input {id} type="checkbox" {value} {checked} {disabled} aria-describedby={describedby} onchange={(e) => onchange(e.currentTarget.checked)} /> {label}</label>

<style>
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: flex-start;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
  }
  input {
    width: 1.125rem;
    height: 1.125rem;
    /* Level with the first line of a label that wraps. */
    margin: 0.1875rem 0 0;
  }
</style>
