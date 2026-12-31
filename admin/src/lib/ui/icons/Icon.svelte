<script lang="ts" module>
  // The admin's own icons (D21), drawn on a 24 px grid as strokes in the text colour.
  const paths = {
    logo: "M12 3l9 9-9 9-9-9z",
    dashboard: "M3 11l9-8 9 8M5 9.5V20h5v-6h4v6h5V9.5",
    collection: "M5 3h14v18H5zM9 8h6M9 12h6M9 16h4",
    media: "M3 5h18v14H3zM3 16l5-5 4 4 3-3 6 6M15.5 9.5h.01",
    settings: "M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1M15 4v4M9 10v4M17 16v4",
    users: "M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM2 21v-1a6 6 0 0 1 6-6h2a6 6 0 0 1 6 6v1M16 3.5a4 4 0 0 1 0 7M22 21v-1a6 6 0 0 0-4-5.6",
    key: "M8 21a4 4 0 1 1 0-8 4 4 0 0 1 0 8zM10.8 14.2L20 5M17 8l3 3M14.5 10.5l2 2",
    clock: "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 7v5l3 2",
    blocks: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
    menu: "M4 6h16M4 12h16M4 18h16",
    chevron: "M6 9l6 6 6-6",
    folder: "M3 6a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z",
    up: "M12 19V5M6 11l6-6 6 6",
    down: "M12 5v14M6 13l6 6 6-6",
    copy: "M9 9h11v11H9zM15 9V4H4v11h5",
    close: "M6 6l12 12M18 6L6 18",
    plus: "M12 5v14M5 12h14",
    grip: "M9 6h.01M15 6h.01M9 12h.01M15 12h.01M9 18h.01M15 18h.01",
    // The rich text toolbar's (D17).
    code: "M9 7l-5 5 5 5M15 7l5 5-5 5",
    bulletList: "M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01",
    orderedList: "M10 6h10M10 12h10M10 18h10M4 4.5l1.5-1V9M3.5 14.5a1.5 1.5 0 1 1 2.5 1.2L3.5 19h3",
    taskList: "M11 6h9M11 12h9M11 18h9M3.5 6l1.5 1.5 3-3M4 11h4v4H4z",
    quote: "M5 7h5v5H5zM10 12c0 3.5-2 5-5 6M14 7h5v5h-5zM19 12c0 3.5-2 5-5 6",
    codeBlock: "M3 4h18v16H3zM10 10l-2 2 2 2M14 10l2 2-2 2",
    rule: "M3 12h18M7 7h10M7 17h10",
    link: "M10 14a4 4 0 0 0 5.66 0l3-3a4 4 0 0 0-5.66-5.66l-1 1M14 10a4 4 0 0 0-5.66 0l-3 3a4 4 0 0 0 5.66 5.66l1-1",
    table: "M3 5h18v14H3zM3 10h18M3 15h18M9 5v14M15 5v14",
    // Someone else is editing (D10).
    lock: "M5 11h14v10H5zM8 11V7a4 4 0 0 1 8 0v4",
  };
  export type IconName = keyof typeof paths;
</script>

<script lang="ts">
  let { name }: { name: IconName } = $props();
</script>

<svg class="icon" viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" focusable="false">
  <path d={paths[name]} />
</svg>
