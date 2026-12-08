<script lang="ts">
  let { label, checked, onchange }: { label: string; checked: boolean; onchange: (on: boolean) => void } = $props();
</script>

<label class="check"><input type="checkbox" {checked} onchange={(e) => onchange(e.currentTarget.checked)} /> {label}</label>

<style>
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
  }
  input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
  }
</style>
