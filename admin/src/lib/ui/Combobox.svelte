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
    delay = 0,
    ...rest
  }: {
    /** What matches `q`; a thrown error's message is shown in place of the options. */
    search: (q: string) => Promise<Option[]>;
    onpick: (option: Option) => void;
    /** After a pick the box empties, ready for the next; otherwise it shows the one picked. */
    multiple?: boolean;
    /** The box's name when no `<label>` points at it. */
    label?: string;
    readOnly?: boolean;
    /** How long typing must pause, in ms, before it searches: each search is a request. */
    delay?: number;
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
  // What a single pick left in the box: Enter on it is for the form.
  let shown = "";
  let busy = $state(false);
  let failed = $state("");
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function find(text: string) {
    clearTimeout(timer);
    const n = ++asked;
    busy = true;
    failed = "";
    let found: Option[];
    try {
      found = await search(text);
    } catch (e) {
      if (n !== asked) return;
      [busy, open, options] = [false, false, []];
      failed = t("combobox.failed", { detail: e instanceof Error ? e.message : String(e) });
      return;
    }
    if (n !== asked) return;
    busy = false;
    options = found;
    active = -1;
    open = true;
  }

  function typed() {
    if (readOnly) return;
    clearTimeout(timer);
    if (delay) timer = setTimeout(() => void find(q), delay);
    else void find(q);
  }

  function close() {
    clearTimeout(timer);
    asked++;
    open = busy = false;
    failed = "";
    active = -1;
  }

  // One live region says it all: searching, how many came back, none, or why it failed.
  const status = $derived(
    failed || (busy ? t("combobox.searching") : open ? (options.length ? t("combobox.results", { count: options.length }) : t("combobox.none")) : ""),
  );

  function pick(o: Option) {
    onpick(o);
    q = multiple ? "" : o.label;
    shown = q;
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
    } else if (e.key === "Enter" && (open || (q.trim() !== "" && q !== shown))) {
      // Enter here is meant for the box, never to submit the form around it.
      e.preventDefault();
      const o = open ? (options[active] ?? (options.length === 1 ? options[0] : undefined)) : undefined;
      if (o) pick(o);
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
    oninput={typed}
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
  <!-- Always there, so a screen reader is watching it when it's set. The count is for the ear;
       the list shows it to the eye. -->
  <p class="none" class:vh={open && options.length > 0} class:failed role="status">{status}</p>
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
  .failed {
    color: var(--c-danger);
  }
  .none:empty {
    padding: 0;
    border: 0;
    box-shadow: none;
  }
</style>
