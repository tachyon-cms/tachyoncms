<script lang="ts" module>
  // The admin's own icons (D21), drawn on a 24 px grid as strokes in the text colour.
  const paths = {
    logo: "M12 3l9 9-9 9-9-9z",
    dashboard: "M3 11l9-8 9 8M5 9.5V20h5v-6h4v6h5V9.5",
    collection: "M5 3h14v18H5zM9 8h6M9 12h6M9 16h4",
    media: "M3 5h18v14H3zM3 16l5-5 4 4 3-3 6 6M15.5 9.5h.01",
    settings: "M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1M15 4v4M9 10v4M17 16v4",
    menu: "M4 6h16M4 12h16M4 18h16",
    chevron: "M6 9l6 6 6-6",
    folder: "M3 6a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z",
    up: "M12 19V5M6 11l6-6 6 6",
    down: "M12 5v14M6 13l6 6 6-6",
    copy: "M9 9h11v11H9zM15 9V4H4v11h5",
    close: "M6 6l12 12M18 6L6 18",
    plus: "M12 5v14M5 12h14",
    grip: "M9 6h.01M15 6h.01M9 12h.01M15 12h.01M9 18h.01M15 18h.01",
  };
  export type IconName = keyof typeof paths;
</script>

<script lang="ts">
  let { name }: { name: IconName } = $props();
</script>

<svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" focusable="false">
  <path d={paths[name]} />
</svg>

<style>
  svg {
    flex: none;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
