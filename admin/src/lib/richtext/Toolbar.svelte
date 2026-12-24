<script lang="ts">
  import type { Editor } from "@tiptap/core";
  import { tick } from "svelte";
  import { targetsOf, linkTitle, schemaOf } from "#lib/fields/relationship.ts";
  import { formContext, listsHere, lockedAt } from "#lib/fields/props.ts";
  import { nameAt } from "#lib/form/conditions.ts";
  import { withoutLocked } from "#lib/form/locks.ts";
  import { defaults } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import LibraryDialog from "#lib/media/LibraryDialog.svelte";
  import { blockLabel, resolveBlocks } from "#lib/schema/blocks.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { can, type Field } from "#lib/session.svelte.ts";
  import Icon, { type IconName } from "#lib/ui/icons/Icon.svelte";
  import LinkDialog, { type LinkAttrs } from "./LinkDialog.svelte";
  import { EDITOR_BLOCK } from "./normalise.ts";
  import { MAX_GRID } from "./paste.ts";

  // The rich text toolbar (D17): marks, then block types, then links, tables and embeds, each
  // only when the field allows it. One tab stop, arrow keys along it (roving tabindex).
  let {
    editor,
    field,
    path,
    label,
    allowed,
    onarm,
  }: {
    editor: Editor;
    field: Field;
    path: string;
    label: string;
    allowed: (feature: string) => boolean;
    /** Called before a control acts: what it does next is the user's edit. */
    onarm: () => void;
  } = $props();

  const uid = $props.id();
  const form = formContext();
  const lists = listsHere();
  const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

  // Bumped on each transaction, so what's active is read again.
  let seen = $state(0);
  $effect(() => {
    const bump = () => seen++;
    editor.on("transaction", bump);
    return () => void editor.off("transaction", bump);
  });
  const read = <T,>(f: () => T): T => (void seen, f());

  type Tool = { feature: string; name: string; text?: string; icon?: IconName; keys?: string; run: () => boolean; on?: () => boolean; can?: () => boolean };
  const chain = () => editor.chain().focus();
  const marks: Tool[] = [
    { feature: "bold", name: "bold", text: "B", keys: "B", run: () => chain().toggleBold().run(), can: () => editor.can().toggleBold() },
    { feature: "italic", name: "italic", text: "I", keys: "I", run: () => chain().toggleItalic().run(), can: () => editor.can().toggleItalic() },
    { feature: "underline", name: "underline", text: "U", keys: "U", run: () => chain().toggleUnderline().run(), can: () => editor.can().toggleUnderline() },
    { feature: "strike", name: "strike", text: "S", keys: "Shift+S", run: () => chain().toggleStrike().run(), can: () => editor.can().toggleStrike() },
    { feature: "code", name: "code", icon: "code", keys: "E", run: () => chain().toggleCode().run(), can: () => editor.can().toggleCode() },
    { feature: "subscript", name: "subscript", text: "x₂", keys: ",", run: () => chain().toggleSubscript().run(), can: () => editor.can().toggleSubscript() },
    { feature: "superscript", name: "superscript", text: "x²", keys: ".", run: () => chain().toggleSuperscript().run(), can: () => editor.can().toggleSuperscript() },
  ];
  const blocks: Tool[] = [
    { feature: "bulletList", name: "bulletList", icon: "bulletList", keys: "Shift+8", run: () => chain().toggleBulletList().run() },
    { feature: "orderedList", name: "orderedList", icon: "orderedList", keys: "Shift+7", run: () => chain().toggleOrderedList().run() },
    { feature: "taskList", name: "taskList", icon: "taskList", keys: "Shift+9", run: () => chain().toggleTaskList().run() },
    { feature: "blockquote", name: "blockquote", icon: "quote", keys: "Shift+B", run: () => chain().toggleBlockquote().run() },
    { feature: "codeBlock", name: "codeBlock", icon: "codeBlock", keys: "Alt+C", run: () => chain().toggleCodeBlock().run() },
  ];
  const isActive = (name: string, attrs?: Record<string, unknown>) => read(() => editor.isActive(name, attrs));
  const shown = (list: Tool[]) => list.filter((x) => allowed(x.feature));

  const names: Record<string, () => string> = {
    bold: () => t("richtext.tool.bold"),
    italic: () => t("richtext.tool.italic"),
    underline: () => t("richtext.tool.underline"),
    strike: () => t("richtext.tool.strike"),
    code: () => t("richtext.tool.code"),
    subscript: () => t("richtext.tool.subscript"),
    superscript: () => t("richtext.tool.superscript"),
    bulletList: () => t("richtext.tool.bulletList"),
    orderedList: () => t("richtext.tool.orderedList"),
    taskList: () => t("richtext.tool.taskList"),
    blockquote: () => t("richtext.tool.blockquote"),
    codeBlock: () => t("richtext.tool.codeBlock"),
    horizontalRule: () => t("richtext.tool.horizontalRule"),
    table: () => t("richtext.tool.table"),
  };
  const toolName = (x: Tool) => names[x.name]();
  const ariaKeys = (keys: string) => `${mac ? "Meta" : "Control"}+${keys}`;
  const titleOf = (x: Tool) => (x.keys ? t("richtext.tool.shortcut", { label: toolName(x), keys: `${mac ? "⌘" : "Ctrl+"}${x.keys.replace("Shift+", mac ? "⇧" : "Shift+").replace("Alt+", mac ? "⌥" : "Alt+")}` }) : toolName(x));

  // Paragraph or heading: H1 to H4 offered, H5 and H6 too while the caret is in one.
  const style = $derived(read(() => (editor.isActive("paragraph") ? "p" : ([1, 2, 3, 4, 5, 6].map((l) => (editor.isActive("heading", { level: l }) ? `h${l}` : "")).find(Boolean) ?? ""))));
  const levels = $derived([1, 2, 3, 4, ...(style === "h5" ? [5] : []), ...(style === "h6" ? [6] : [])]);
  // A keyboard change keeps focus on the list: Firefox and Safari change a closed list on each
  // arrow or letter, so moving focus to the text would stop the keyboard at the first option
  // (3.2.2). A pick with a pointer from the open list is done, so it goes back to the text.
  let pointed = false;
  function setStyle(v: string) {
    onarm();
    const c = pointed ? chain() : editor.chain();
    pointed = false;
    if (v === "p") c.setParagraph().run();
    else if (v.startsWith("h")) c.setHeading({ level: Number(v.slice(1)) as 1 | 2 | 3 | 4 | 5 | 6 }).run();
  }

  // What Insert offers: a linked document, a file from each upload collection, each block type.
  // A type with a field the user can't write isn't offered: the save would be refused.
  const targets = $derived(targetsOf(field).filter(Boolean));
  const locked = $derived(lockedAt(form, field, path));
  const uploads = $derived(
    allowed("upload")
      ? Object.keys((field.upload as { collections?: Record<string, unknown> } | undefined)?.collections ?? {}).filter(
          (s) => can(s, "read") && schemaOf(s, form.schemas) && !locked.uploads.includes(s),
        )
      : [],
  );
  const blockTypes = $derived(allowed("block") ? resolveBlocks(field, form.schemas, nameAt(path, lists())).filter((b) => !locked.blocks.includes(b.slug)) : []);
  const offersRelationship = $derived(allowed("relationship") && targets.length > 0);
  const inserts = $derived(offersRelationship || uploads.length > 0 || blockTypes.length > 0);

  const m = $derived(shown(marks));
  const b = $derived(shown(blocks));
  const heading = $derived(allowed("heading"));
  const hr = $derived(allowed("horizontalRule"));
  const linkOn = $derived(allowed("link"));
  const table = $derived(allowed("table"));
  const second = $derived((heading ? 1 : 0) + b.length + (hr ? 1 : 0));

  let bar = $state<HTMLElement>();
  let current = $state(0);
  let menu = $state(false);
  let menuButton = $state<HTMLButtonElement>();
  let menuList = $state<HTMLElement>();
  let dialog = $state<null | { kind: "link"; initial?: LinkAttrs } | { kind: "node" } | { kind: "library"; slug: string }>(null);

  const tools = () => [...(bar?.querySelectorAll<HTMLElement>("[data-tool]") ?? [])];
  function rove(e: KeyboardEvent) {
    const all = tools();
    const at = all.indexOf(e.target as HTMLElement);
    if (at < 0 || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
    // A select would change its value on Left and Right in some browsers: here they move.
    e.preventDefault();
    const to = e.key === "Home" ? 0 : e.key === "End" ? all.length - 1 : (at + (e.key === "ArrowRight" ? 1 : -1) + all.length) % all.length;
    current = to;
    all[to].focus();
  }
  const stop = (el: HTMLElement) => {
    const sync = () => (current = tools().indexOf(el));
    el.addEventListener("focus", sync);
    return () => el.removeEventListener("focus", sync);
  };
  const tabindex = (i: number) => (i === current ? 0 : -1);

  // A pressed button would take focus and the editor's selection with it.
  const keep = (e: MouseEvent) => e.preventDefault();

  function act(x: Tool) {
    onarm();
    x.run();
  }

  async function openMenu() {
    menu = !menu;
    await tick();
    if (menu) menuList?.querySelector("button")?.focus();
  }
  function closeMenu(refocus: boolean) {
    menu = false;
    if (refocus) menuButton?.focus();
  }

  // The link at the caret, if any.
  const link = $derived(read(() => (editor.isActive("link") ? (editor.getAttributes("link") as Partial<LinkAttrs>) : null)));
  const web = (href: unknown): href is string => typeof href === "string" && /^https?:\/\//i.test(href);

  // In a table, Table opens what changes it; elsewhere it adds one. Rows and columns go only
  // as far as the server's node limit, which a wider grid would pass.
  const inTable = $derived(table && isActive("table"));
  let tableMenu = $state(false);
  let tableButton = $state<HTMLButtonElement>();
  let tableList = $state<HTMLElement>();
  /** The table at the caret, if any. */
  function tableAt() {
    const from = editor.state.selection.$from;
    for (let d = from.depth; d > 0; d--) if (from.node(d).type.name === "table") return from.node(d);
    return null;
  }
  /** Its rows, and its columns counting spans. */
  function size(): { rows: number; cols: number } {
    const n = tableAt();
    let cols = 0;
    n?.firstChild?.forEach((c) => (cols += Number(c.attrs.colspan) || 1));
    return { rows: n?.childCount ?? 0, cols };
  }
  /** Whether the table at the caret starts with a row of header cells. */
  const headerRow = () => tableAt()?.firstChild?.firstChild?.type.name === "tableHeader";
  type TableAction = { key: string; label: () => string; run: (c: ReturnType<typeof chain>) => ReturnType<typeof chain>; can: () => boolean; on?: () => boolean };
  const fits = (rows: number, cols: number) => {
    const s = size();
    return (s.rows + rows) * (s.cols + cols) <= MAX_GRID;
  };
  const tableActions: TableAction[] = [
    { key: "rowBefore", label: () => t("richtext.table.rowBefore"), run: (c) => c.addRowBefore(), can: () => editor.can().addRowBefore() && fits(1, 0) },
    { key: "rowAfter", label: () => t("richtext.table.rowAfter"), run: (c) => c.addRowAfter(), can: () => editor.can().addRowAfter() && fits(1, 0) },
    { key: "columnBefore", label: () => t("richtext.table.columnBefore"), run: (c) => c.addColumnBefore(), can: () => editor.can().addColumnBefore() && fits(0, 1) },
    { key: "columnAfter", label: () => t("richtext.table.columnAfter"), run: (c) => c.addColumnAfter(), can: () => editor.can().addColumnAfter() && fits(0, 1) },
    { key: "deleteRow", label: () => t("richtext.table.deleteRow"), run: (c) => c.deleteRow(), can: () => editor.can().deleteRow() },
    { key: "deleteColumn", label: () => t("richtext.table.deleteColumn"), run: (c) => c.deleteColumn(), can: () => editor.can().deleteColumn() },
    { key: "headerRow", label: () => t("richtext.table.headerRow"), run: (c) => c.toggleHeaderRow(), can: () => editor.can().toggleHeaderRow(), on: headerRow },
    { key: "deleteTable", label: () => t("richtext.table.deleteTable"), run: (c) => c.deleteTable(), can: () => editor.can().deleteTable() },
  ];
  async function openTableMenu() {
    tableMenu = !tableMenu;
    await tick();
    if (tableMenu) tableList?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
  }
  function closeTableMenu(refocus: boolean) {
    tableMenu = false;
    if (refocus) tableButton?.focus();
  }
  function tableAct(a: TableAction) {
    onarm();
    tableMenu = false;
    a.run(chain()).run();
  }

  function openLink() {
    onarm();
    dialog = { kind: "link", initial: link ? { href: link.href ?? null, doc: link.doc ?? null, newTab: link.newTab ?? null } : undefined };
  }
  function closeDialog() {
    dialog = null;
    editor.commands.focus();
  }
  function applyLink(a: LinkAttrs) {
    onarm();
    const attrs = { href: a.href, doc: a.doc, newTab: a.newTab };
    if (editor.state.selection.empty && !editor.isActive("link")) {
      const text = a.href ?? linkTitle(form.links, { relationTo: a.doc!.relationTo, id: a.doc!.value });
      chain().insertContent({ type: "text", text, marks: [{ type: "link", attrs }] }).run();
    } else chain().extendMarkRange("link").setMark("link", attrs).run();
    closeDialog();
  }
  function removeLink() {
    onarm();
    chain().extendMarkRange("link").unsetMark("link").run();
    closeDialog();
  }

  /** Adds `content` at the caret; after a chosen embed, never in its place. */
  function insert(content: Record<string, unknown>) {
    onarm();
    const sel = editor.state.selection as { node?: unknown; to: number };
    (sel.node ? chain().insertContentAt(sel.to, content) : chain().insertContent(content)).run();
  }
  /** A new node's fields: their defaults, without what the field can't gain. */
  const seeded = (fields: Field[]) => withoutLocked(fields, defaults(fields, form.schemas), path, (p) => lockedAt(form, field, p), form.schemas);
  function insertBlock(slug: string, fields: Field[]) {
    closeMenu(false);
    const f = seeded(fields);
    insert({ type: EDITOR_BLOCK, attrs: { blockType: slug, ...(Object.keys(f).length && { fields: f }) } });
  }
  function nodeFields(slug: string): Field[] {
    return ((field.upload as { collections?: Record<string, { fields?: Field[] }> }).collections?.[slug]?.fields ?? []) as Field[];
  }
</script>

<!-- Safari doesn't focus a clicked button, so a click elsewhere is watched for, not focus. -->
<svelte:window
  onpointerdown={(e) => {
    const inside = (e.target as Element).closest?.(".insert");
    if (menu && !inside) closeMenu(false);
    if (tableMenu && !inside) closeTableMenu(false);
  }}
/>

<!-- svelte-ignore a11y_interactive_supports_focus (its controls are the tab stop, one at a time) -->
<div class="bar" role="toolbar" aria-label={t("richtext.toolbar", { label })} bind:this={bar} onkeydown={rove}>
  {#snippet button(x: Tool, i: number, toggle: boolean)}
    {@const on = toggle && isActive(x.name)}
    {@const off = x.can && !read(x.can)}
    <button
      type="button"
      data-tool
      tabindex={tabindex(i)}
      aria-label={toolName(x)}
      title={titleOf(x)}
      aria-keyshortcuts={x.keys ? ariaKeys(x.keys) : undefined}
      aria-pressed={toggle ? on : undefined}
      aria-disabled={off ? "true" : undefined}
      class:text={!!x.text}
      class={x.name}
      onpointerdown={onarm}
      onmousedown={keep}
      onclick={() => !off && act(x)}
      {@attach stop}
    >
      {#if x.icon}<Icon name={x.icon} />{:else}<span aria-hidden="true">{x.text}</span>{/if}
    </button>
  {/snippet}
  {#if m.length}
    <div class="group">
      {#each m as x, i (x.name)}{@render button(x, i, true)}{/each}
    </div>
  {/if}
  {#if second}
    <div class="group">
      {#if heading}
        <select
          data-tool
          tabindex={tabindex(m.length)}
          aria-label={t("richtext.tool.style")}
          value={style}
          onpointerdown={(e) => {
            onarm();
            // iOS changes the value while its wheel is still open; focusing the text then would
            // raise the keyboard over it.
            pointed = e.pointerType !== "touch";
          }}
          onkeydown={() => (pointed = false)}
          onchange={(e) => setStyle(e.currentTarget.value)}
          {@attach stop}
        >
          {#if !style}<option value="" disabled>{t("richtext.tool.other")}</option>{/if}
          <option value="p">{t("richtext.tool.paragraph")}</option>
          {#each levels as l (l)}<option value="h{l}">{t("richtext.tool.heading", { level: l })}</option>{/each}
        </select>
      {/if}
      {#each b as x, i (x.name)}{@render button(x, m.length + (heading ? 1 : 0) + i, true)}{/each}
      {#if hr}
        {@render button(
          { feature: "horizontalRule", name: "horizontalRule", icon: "rule", run: () => chain().setHorizontalRule().run() },
          m.length + (heading ? 1 : 0) + b.length,
          false,
        )}
      {/if}
    </div>
  {/if}
  {#if linkOn || table || inserts}
    {@const base = m.length + second}
    <div class="group">
      {#if linkOn}
        <button
          type="button"
          data-tool
          tabindex={tabindex(base)}
          aria-label={t("richtext.tool.link")}
          title={t("richtext.tool.link")}
          onpointerdown={onarm}
          onmousedown={keep}
          onclick={openLink}
          {@attach stop}><Icon name="link" /></button
        >
      {/if}
      {#if inTable}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div
          class="insert"
          onkeydown={(e) => e.key === "Escape" && tableMenu && (e.preventDefault(), e.stopPropagation(), closeTableMenu(true))}
          onfocusout={(e) => {
            const to = e.relatedTarget as Node | null;
            if (tableMenu && to && !e.currentTarget.contains(to)) closeTableMenu(false);
          }}
        >
          <button
            type="button"
            data-tool
            class="menu-button"
            tabindex={tabindex(base + (linkOn ? 1 : 0))}
            aria-expanded={tableMenu}
            aria-controls="{uid}-table"
            bind:this={tableButton}
            onpointerdown={onarm}
            onclick={openTableMenu}
            {@attach stop}><Icon name="table" />{t("richtext.tool.table")}<Icon name="chevron" /></button
          >
          <ul id="{uid}-table" bind:this={tableList} hidden={!tableMenu}>
            {#each tableActions as a (a.key)}
              <li>
                <button type="button" disabled={!read(a.can)} aria-pressed={a.on ? read(a.on) : undefined} onmousedown={keep} onclick={() => tableAct(a)}
                  >{a.label()}</button
                >
              </li>
            {/each}
          </ul>
        </div>
      {:else if table}
        {@render button(
          { feature: "table", name: "table", icon: "table", run: () => chain().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run() },
          base + (linkOn ? 1 : 0),
          false,
        )}
      {/if}
      {#if inserts}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div
          class="insert"
          onkeydown={(e) => e.key === "Escape" && menu && (e.preventDefault(), e.stopPropagation(), closeMenu(true))}
          onfocusout={(e) => {
            // Tabbed away: the menu goes with focus. A click elsewhere is the window's to see.
            const to = e.relatedTarget as Node | null;
            if (menu && to && !e.currentTarget.contains(to)) closeMenu(false);
          }}
        >
          <button
            type="button"
            data-tool
            class="menu-button"
            tabindex={tabindex(base + (linkOn ? 1 : 0) + (table ? 1 : 0))}
            aria-expanded={menu}
            aria-controls="{uid}-insert"
            bind:this={menuButton}
            onpointerdown={onarm}
            onclick={openMenu}
            {@attach stop}>{t("richtext.tool.insert")}<Icon name="chevron" /></button
          >
          <ul id="{uid}-insert" bind:this={menuList} hidden={!menu}>
            {#if offersRelationship}
              <li>
                <button
                  type="button"
                  onclick={() => {
                    closeMenu(false);
                    dialog = { kind: "node" };
                  }}>{t("richtext.insert.relationship")}</button
                >
              </li>
            {/if}
            {#each uploads as slug (slug)}
              <li>
                <button
                  type="button"
                  onclick={() => {
                    closeMenu(false);
                    dialog = { kind: "library", slug };
                  }}>{t("richtext.insert.upload", { label: labelOf(schemaOf(slug, form.schemas) ?? { slug }).plural })}</button
                >
              </li>
            {/each}
            {#each blockTypes as bt (bt.slug)}
              <li><button type="button" onclick={() => insertBlock(bt.slug, bt.fields)}>{blockLabel(bt)}</button></li>
            {/each}
          </ul>
        </div>
      {/if}
    </div>
  {/if}
</div>

{#if link && linkOn}
  <div class="linkbar" role="group" aria-label={t("richtext.link.bar")}>
    {#if link.doc}
      <span class="where">{t("richtext.link.to", { title: linkTitle(form.links, { relationTo: link.doc.relationTo, id: link.doc.value }) })}</span>
    {:else}
      <span class="where">{link.href ?? ""}</span>
      {#if web(link.href)}
        <a href={link.href} target="_blank" rel="noopener noreferrer">{t("richtext.link.open")} <span class="vh">{t("richtext.link.openIn", { href: link.href })}</span></a>
      {/if}
    {/if}
    <button type="button" class="link" onclick={openLink}>{t("richtext.link.edit")}</button>
    <button type="button" class="link" onclick={removeLink}>{t("richtext.link.remove")}</button>
  </div>
{/if}

{#if dialog?.kind === "link"}
  <LinkDialog {field} initial={dialog.initial} onapply={applyLink} onremove={dialog.initial ? removeLink : undefined} onclose={closeDialog} />
{:else if dialog?.kind === "node"}
  <LinkDialog
    {field}
    node
    onapply={(a) => {
      insert({ type: "relationship", attrs: { relationTo: a.doc!.relationTo, value: a.doc!.value } });
      dialog = null;
    }}
    onclose={closeDialog}
  />
{:else if dialog?.kind === "library"}
  {@const slug = dialog.slug}
  <LibraryDialog
    schema={schemaOf(slug, form.schemas)!}
    field={{ name: "file", type: "upload", relationTo: slug }}
    chosen={[]}
    many={false}
    opener={editor.view.dom}
    onpick={(d) => {
      const title = typeof d.filename === "string" ? d.filename : d.id;
      form.links.set(`${slug}:${d.id}`, typeof d.thumbnailURL === "string" ? { title, thumbnail: d.thumbnailURL } : { title });
      const f = seeded(nodeFields(slug));
      insert({ type: "upload", attrs: { relationTo: slug, value: d.id, ...(Object.keys(f).length && { fields: f }) } });
    }}
    onclose={() => (dialog = null)}
  />
{/if}

<style>
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.25rem;
    padding: 0.25rem;
    border: 1px solid var(--c-border);
    border-bottom-color: var(--c-line);
    border-radius: 4px 4px 0 0;
    background: var(--c-bg);
  }
  .group {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.125rem;
  }
  .group + .group {
    padding-left: 0.375rem;
    border-left: 1px solid var(--c-line);
  }
  button[data-tool] {
    display: inline-grid;
    place-items: center;
    min-width: 2rem;
    min-height: 2rem;
    padding: 0 0.375rem;
    border: 1px solid transparent;
    border-radius: 4px;
    background: none;
    color: var(--c-text);
    line-height: 1;
  }
  button[data-tool]:hover:not([aria-disabled]) {
    background: var(--c-surface);
    border-color: var(--c-line);
  }
  button[data-tool][aria-pressed="true"] {
    background: var(--c-accent-soft);
    border-color: var(--c-accent);
    color: var(--c-accent);
  }
  button[data-tool][aria-disabled] {
    color: var(--c-muted);
    cursor: not-allowed;
  }
  .text span {
    font-size: 0.9375rem;
  }
  .bold span {
    font-weight: 700;
  }
  .italic span {
    font-style: italic;
    font-family: Georgia, serif;
  }
  .underline span {
    text-decoration: underline;
  }
  .strike span {
    text-decoration: line-through;
  }
  /* Beats the field frame's own sizing of every control inside it. */
  .bar select[data-tool] {
    width: auto;
    height: 2rem;
    min-height: 0;
    padding: 0 0.375rem;
    font-size: 0.875rem;
  }
  .menu-button {
    display: inline-flex !important;
    gap: 0.25rem;
    align-items: center;
    padding-inline: 0.5rem !important;
  }
  .insert {
    position: relative;
  }
  ul {
    position: absolute;
    z-index: 5;
    top: calc(100% + 0.25rem);
    right: 0;
    min-width: 12rem;
    margin: 0;
    padding: 0.25rem;
    border: 1px solid var(--c-border);
    border-radius: 6px;
    background: var(--c-surface);
    box-shadow: 0 6px 20px rgb(17 19 21 / 0.14);
    list-style: none;
  }
  ul[hidden] {
    display: none;
  }
  ul button {
    display: block;
    width: 100%;
    border: 0;
    border-radius: 4px;
    background: none;
    text-align: left;
  }
  ul button:hover,
  ul button:focus-visible {
    background: var(--c-bg);
  }
  .linkbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.25rem 0.75rem;
    padding: 0.375rem 0.625rem;
    border-inline: 1px solid var(--c-border);
    border-bottom: 1px solid var(--c-line);
    background: var(--c-accent-soft);
    font-size: 0.875rem;
  }
  .linkbar button {
    min-height: 1.75rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
  .where {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--c-muted);
  }
</style>
