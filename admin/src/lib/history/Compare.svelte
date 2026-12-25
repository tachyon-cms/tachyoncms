<script lang="ts">
  // The changes between two sides as a table (D3, D5, D12): a row per change, the field on the
  // left, what went and what came on the right, each marked for a screen reader too.
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { DiffRow } from "./diff.ts";

  let { rows, caption }: { rows: DiffRow[]; caption: string } = $props();

  // The JSON rows whose whole value is open, by place in `rows`.
  let all = $state<number[]>([]);
</script>

{#snippet text(value: string, code = false)}{#if code}<code>{value}</code>{:else}{value}{/if}{/snippet}
{#snippet del(value: string, code = false)}<del><span class="vh">{t("history.removed")}</span>{@render text(value, code)}</del>{/snippet}
{#snippet ins(value: string, code = false)}<ins><span class="vh">{t("history.added")}</span>{@render text(value, code)}</ins>{/snippet}

{#if !rows.length}
  <p>{t("history.noDifferences")}</p>
{:else}
  <table class="diff">
    <caption>{caption}</caption>
    <tbody>
      {#each rows as row, i (i)}
        {@const [before, after] = row.full && all.includes(i) ? [row.full.before, row.full.after] : [row.before, row.after]}
        <tr>
          <th scope="row">{#if row.known}{row.label}{:else}<code>{row.label}</code>{/if}</th>
          {#if row.kind === "rich" && row.formatOnly}
            <td>{t("history.formatOnly")}</td>
          {:else if row.kind === "rich" && row.parts}
            <td class="words">{#each row.parts as part, j (j)}{#if part.kind === "del"}{@render del(part.text)}{:else if part.kind === "ins"}{@render ins(part.text)}{:else}{part.text}{/if}{/each}</td>
          {:else if row.kind === "rich"}
            <td>
              <p>{t("history.tooLong")}</p>
              <!-- Scroll boxes take focus, so a keyboard can scroll them. -->
              <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
              <pre tabindex="0">{@render del(row.before)}</pre>
              <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
              <pre tabindex="0">{@render ins(row.after)}</pre>
            </td>
          {:else}
            <td>
              {#if row.kind === "reorder"}<div>{t("history.reordered")}</div>{/if}
              {#if row.op === "added"}{before}{:else}{@render del(before, row.kind === "json")}{/if}
              <span aria-hidden="true">{t("history.arrow")}</span>
              {#if row.op === "removed"}{after}{:else}{@render ins(after, row.kind === "json")}{/if}
              {#if row.full && !all.includes(i)}<button type="button" onclick={() => all.push(i)}>{t("history.showAll")}</button>{/if}
            </td>
          {/if}
        </tr>
      {/each}
    </tbody>
  </table>
{/if}

<style>
  .diff {
    width: 100%;
    border-collapse: collapse;
    background: var(--c-surface);
  }
  caption {
    padding-bottom: 0.5rem;
    text-align: start;
    color: var(--c-muted);
  }
  th,
  td {
    padding: 0.625rem 0.75rem;
    border-top: 1px solid var(--c-line);
    text-align: start;
    vertical-align: top;
    overflow-wrap: anywhere;
  }
  th {
    width: 30%;
  }
  .words,
  pre {
    white-space: pre-wrap;
  }
  pre {
    max-height: 15rem;
    overflow: auto;
    font: inherit;
  }
  del,
  ins {
    padding: 0 0.125rem;
    border-radius: 2px;
    color: var(--c-text);
  }
  del {
    background: var(--c-danger-soft);
    text-decoration-color: var(--c-danger);
  }
  ins {
    background: var(--c-ok-soft);
    text-decoration-color: var(--c-ok);
  }
</style>
