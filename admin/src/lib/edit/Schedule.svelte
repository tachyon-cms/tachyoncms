<script lang="ts">
  import DateField from "#lib/fields/Date.svelte";
  import { t } from "#lib/i18n/t.ts";

  // The publish and unpublish times the publish box schedules (D15): each a date and a time in
  // the browser's zone, named beside them, held as UTC.
  let {
    publishAt = $bindable(),
    unpublishAt = $bindable(),
    errors = {},
    timeZone,
    onclose,
  }: {
    publishAt: string | null;
    unpublishAt: string | null;
    errors?: { publishAt?: string[]; unpublishAt?: string[] };
    timeZone: string;
    onclose: () => void;
  } = $props();
  const access = { create: true, update: true };
</script>

<div class="schedule">
  <DateField
    field={{ name: "publishAt", type: "date", label: t("schedule.publishAt") }}
    path="publishAt"
    bind:value={publishAt}
    readOnly={false}
    errors={errors.publishAt ?? []}
    {access}
    {timeZone}
  />
  <DateField
    field={{ name: "unpublishAt", type: "date", label: t("schedule.unpublishAt") }}
    path="unpublishAt"
    bind:value={unpublishAt}
    readOnly={false}
    errors={errors.unpublishAt ?? []}
    {access}
    {timeZone}
  />
  <button type="button" class="close" onclick={onclose}>{t("schedule.close")}</button>
</div>

<style>
  .schedule {
    margin: 0.5rem 0 0;
    padding: 0.75rem 0 0;
    border-top: 1px solid var(--c-line);
  }
  .schedule :global(fieldset) {
    margin: 0 0 0.75rem;
  }
  /* Date and time on one row in the 20rem column; the zone goes under them. */
  .schedule :global(.pair) {
    gap: 0.25rem 0.5rem;
  }
  .schedule :global(.pair input) {
    padding-inline: 0.5rem;
    font-size: 0.875rem;
  }
  .close {
    min-height: 1.5rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
</style>
