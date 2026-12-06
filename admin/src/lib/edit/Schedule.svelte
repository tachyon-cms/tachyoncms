<script lang="ts">
  import DateField from "#lib/fields/Date.svelte";
  import { t } from "#lib/i18n/t.ts";

  // The publish and unpublish times the publish box schedules (D15): each a date and a time in
  // the browser's zone, named beside them, held as UTC.
  let {
    publishAt = $bindable(),
    unpublishAt = $bindable(),
    invalid = $bindable(false),
    errors = {},
    timeZone,
    now,
    onclose,
  }: {
    publishAt: string | null;
    unpublishAt: string | null;
    /** Whether a time can't be used as it stands, so nothing should be sent yet. */
    invalid?: boolean;
    /** What the server said of each time. */
    errors?: { publishAt?: string[]; unpublishAt?: string[] };
    timeZone: string;
    now: number;
    onclose: () => void;
  } = $props();
  const access = { create: true, update: true };
  let partPublish = $state(false);
  let partUnpublish = $state(false);
  let fillPublish = $state(false);
  let fillUnpublish = $state(false);
  let leftPublish = $state(false);
  let leftUnpublish = $state(false);
  // The server's own checks (a future time, unpublish after publish), said before sending.
  const check = (at: string | null, part: boolean, after?: string | null): string[] =>
    part
      ? [t("schedule.needsDate")]
      : at && Date.parse(at) <= now
        ? [t("schedule.future")]
        : at && after && Date.parse(at) <= Date.parse(after)
          ? [t("schedule.afterPublish")]
          : [];
  const all = $derived({ publishAt: check(publishAt, partPublish), unpublishAt: check(unpublishAt, partUnpublish, publishAt) });
  // A date typed before its time reads as midnight, so "in the past" waits until both are in,
  // or the pair is left; the button waits regardless.
  const said = (list: string[], whole: boolean) => (whole ? list : list.filter((m) => m !== t("schedule.future")));
  const mine = $derived({
    publishAt: said(all.publishAt, fillPublish || leftPublish),
    unpublishAt: said(all.unpublishAt, fillUnpublish || leftUnpublish),
  });
  // From the date to the time stays inside the pair, which isn't leaving it.
  const left = (e: FocusEvent & { currentTarget: HTMLElement }) => !e.currentTarget.contains(e.relatedTarget as Node | null);
  $effect(() => {
    invalid = all.publishAt.length + all.unpublishAt.length > 0;
  });
</script>

<div class="schedule">
  <div onfocusout={(e) => left(e) && (leftPublish = true)}>
    <DateField
      field={{ name: "publishAt", type: "date", label: t("schedule.publishAt") }}
      path="publishAt"
      bind:value={publishAt}
      bind:incomplete={partPublish}
      bind:filled={fillPublish}
      readOnly={false}
      errors={[...mine.publishAt, ...(errors.publishAt ?? [])]}
      {access}
      {timeZone}
    />
  </div>
  <div onfocusout={(e) => left(e) && (leftUnpublish = true)}>
    <DateField
      field={{ name: "unpublishAt", type: "date", label: t("schedule.unpublishAt") }}
      optional
      path="unpublishAt"
      bind:value={unpublishAt}
      bind:incomplete={partUnpublish}
      bind:filled={fillUnpublish}
      readOnly={false}
      errors={[...mine.unpublishAt, ...(errors.unpublishAt ?? [])]}
      {access}
      {timeZone}
    />
  </div>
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
