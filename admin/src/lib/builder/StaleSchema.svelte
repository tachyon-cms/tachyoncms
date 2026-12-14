<script lang="ts">
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";

  // Someone else saved this type since it loaded (D18): what they changed, and whose to go on from.
  let { name, changes, onreload, onmine }: { name: string; changes: string; onreload: () => void; onmine: () => void } = $props();
</script>

<p role="status">{changes ? t("builder.stale.body", { name, changes }) : t("builder.stale.bodyNone", { name })}</p>
<div class="buttons">
  <button type="button" onclick={() => confirm(t("stale.discard")) && onreload()}>{t("builder.stale.reload")}</button>
  <!-- Loses nothing, so it takes focus. -->
  <button type="button" class="primary" data-focus onclick={onmine}>{t("builder.stale.mine")}</button>
</div>

<style>
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
