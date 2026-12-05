<script lang="ts" module>
  export type Option = { value: string; label: string };
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";

  // An ARIA 1.2 combobox: a text box that searches as it's typed into, and a list to pick from
  // by arrow keys and Enter, or by pointer. Focus stays in the box; the option under the
  // arrows is `aria-activedescendant`.
  let {
    search,
    onpick,
    multiple = false,
    label,
    readOnly = false,
    ...rest
  }: {
    search: (q: string) => Promise<Option[]>;
    onpick: (option: Option) => void;
    /** After a pick the box empties, ready for the next; otherwise it shows the one picked. */
    multiple?: boolean;
    /** The box's name when no `<label>` points at it. */
    label?: string;
    readOnly?: boolean;
    id?: string;
    placeholder?: string;
    "aria-describedby"?: string;
    "aria-invalid"?: "true";
    "aria-readonly"?: "true";
  } = $props();
  const uid = $props.id();
  let q = $state("");
  let open = $state(false);
  let options = $state<Option[]>([]);
  let active = $state(-1);
  // Only the latest search's answer counts.
  let asked = 0;

  async function find(text: string) {
    const n = ++asked;
    const found = await search(text);
    if (n !== asked) return;
    options = found;
    active = -1;
    open = true;
  }

  function close() {
    asked++;
    open = false;
    active = -1;
  }

  function pick(o: Option) {
    onpick(o);
    q = multiple ? "" : o.label;
    close();
  }

  function keydown(e: KeyboardEvent) {
    if (readOnly) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (!open) void find(q);
      else active = Math.min(active + 1, options.length - 1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (open) active = Math.max(active - 1, 0);
    } else if (e.key === "Enter" && open && options[active]) {
      e.preventDefault();
      pick(options[active]);
    } else if (e.key === "Escape" && open) {
      e.preventDefault();
      close();
    }
  }
</script>

<div class="combo">
  <input
    {...rest}
    type="text"
    role="combobox"
    autocomplete="off"
    aria-label={label}
    aria-expanded={open}
    aria-controls="{uid}-list"
    aria-autocomplete="list"
    aria-activedescendant={open && active >= 0 ? `${uid}-${active}` : undefined}
    readonly={readOnly}
    bind:value={q}
    oninput={() => !readOnly && void find(q)}
    onkeydown={keydown}
    onblur={close}
  />
  <ul id="{uid}-list" role="listbox" aria-label={label ?? t("combobox.options")} hidden={!open || !options.length}>
    {#each options as o, i (o.value)}
      <!-- Pointer only: the keyboard moves through the options from the box. -->
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <li
        id="{uid}-{i}"
        role="option"
        aria-selected={i === active}
        onmousedown={(e) => e.preventDefault()}
        onclick={() => pick(o)}
      >
        {o.label}
      </li>
    {/each}
  </ul>
  {#if open && !options.length}<p class="none" role="status">{t("combobox.none")}</p>{/if}
</div>

<style>
  .combo {
    position: relative;
    flex: 1;
    min-width: 0;
  }
  ul,
  .none {
    position: absolute;
    z-index: 10;
    left: 0;
    right: 0;
    margin: 0.25rem 0 0;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    background: var(--c-surface);
    box-shadow: 0 4px 12px rgb(17 19 21 / 0.15);
  }
  ul {
    max-height: 16rem;
    overflow-y: auto;
    padding: 0.25rem 0;
    list-style: none;
  }
  ul[hidden] {
    display: none;
  }
  li {
    padding: 0.375rem 0.625rem;
    min-height: 1.5rem;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  li:hover,
  li[aria-selected="true"] {
    background: var(--c-accent);
    color: #fff; /* 6.1:1 on --c-accent */
  }
  .none {
    padding: 0.5rem 0.625rem;
    color: var(--c-muted);
  }
</style>
