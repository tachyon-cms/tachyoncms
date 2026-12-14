<script lang="ts">
  import { afterNavigate } from "$app/navigation";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";
  import { t } from "#lib/i18n/t.ts";
  import type { NavItem } from "#lib/nav.ts";
  import Icon, { type IconName } from "./icons/Icon.svelte";

  let { items }: { items: NavItem[] } = $props();
  let nav = $state<HTMLElement>();

  // Consecutive items of one group share its heading.
  const groups = $derived(
    items.reduce<{ name: string | null; items: NavItem[] }[]>((out, item) => {
      const last = out.at(-1);
      if (last && last.name === item.group) last.items.push(item);
      else out.push({ name: item.group, items: [item] });
      return out;
    }, []),
  );

  const home = resolve("/");
  const current = (href: string) =>
    (href === home ? page.url.pathname === href : page.url.pathname.startsWith(href)) ? "page" : undefined;

  // Under 960 px the sidebar is a popover the Menu button opens. Going somewhere closes it, and
  // so does widening the window, or its backdrop would stay over the page.
  const close = () => {
    if (nav?.matches(":popover-open")) nav.hidePopover();
  };
  afterNavigate(close);
  $effect(() => {
    const wide = matchMedia("(min-width: 960px)");
    wide.addEventListener("change", close);
    return () => wide.removeEventListener("change", close);
  });
</script>

<nav id="sidebar" aria-label={t("nav.label")} popover bind:this={nav}>
  <p class="brand"><Icon name="logo" />{t("nav.brand")}</p>
  <ul>
    <li>
      <a href={home} aria-current={current(home)}><Icon name="dashboard" />{t("nav.dashboard")}</a>
    </li>
  </ul>
  {#each groups as group, i (i)}
    {#if group.name}<h2>{group.name}</h2>{/if}
    <!-- A group named "" is a last section with no heading (R16), set apart by a rule. -->
    <ul class:apart={group.name === ""}>
      {#each group.items as item (item.href)}
        <li>
          <a href={item.href} aria-current={current(item.href)}><Icon name={item.icon as IconName} />{item.label}</a>
        </li>
      {/each}
    </ul>
  {/each}
</nav>

<style>
  nav {
    box-sizing: border-box;
    width: 220px;
    padding: 0 0 1.5rem;
    background: var(--c-side-bg);
    color: var(--c-side-text);
    overflow-y: auto;
  }
  /* Beside the content on a wide screen, whether or not the popover is open. */
  @media (min-width: 960px) {
    nav[popover] {
      display: block;
      position: sticky;
      inset: auto;
      top: 0;
      height: 100vh;
      margin: 0;
      border: 0;
    }
  }
  /* A slide-over from the left on a narrow one. */
  @media (max-width: 959.98px) {
    nav[popover]:popover-open {
      inset: 0 auto 0 0;
      height: 100%;
      max-height: none;
      margin: 0;
      border: 0;
    }
  }
  nav::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  .brand {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    margin: 0;
    padding: 1rem;
    font-weight: 600;
  }
  h2 {
    margin: 1.25rem 0 0.25rem;
    padding: 0 1rem;
    color: var(--c-side-muted);
    font-size: 0.75rem;
    font-weight: 600;
    letter-spacing: 0.05em;
    text-transform: uppercase;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .apart {
    margin: 1.25rem 1rem 0;
    padding-top: 0.75rem;
    border-top: 1px solid rgb(255 255 255 / 0.12);
  }
  .apart a {
    margin: 0 -1rem;
  }
  a {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    min-height: 2.25rem;
    padding: 0 1rem;
    border-left: 3px solid transparent;
    color: inherit;
    text-decoration: none;
  }
  a:hover {
    background: rgb(255 255 255 / 0.06);
  }
  a[aria-current="page"] {
    border-left-color: var(--c-side-active);
    color: var(--c-side-active);
    font-weight: 600;
  }
  a:focus-visible {
    outline-color: var(--c-side-active);
    outline-offset: -2px;
  }
</style>
