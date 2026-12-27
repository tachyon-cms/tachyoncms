import "./text.ts";
import { t } from "#lib/i18n/t.ts";

// Literal keys, so the key check in t.test.ts sees each one used.
const kinds: Record<string, () => string> = {
  publish: () => t("jobs.kind.publish"),
  unpublish: () => t("jobs.kind.unpublish"),
  image_sizes: () => t("jobs.kind.imageSizes"),
  regenerate_sizes: () => t("jobs.kind.regenerateSizes"),
  file_attributes: () => t("jobs.kind.fileAttributes"),
  hash_files: () => t("jobs.kind.hashFiles"),
  file_cleanup: () => t("jobs.kind.fileCleanup"),
  file_cleanup_sweep: () => t("jobs.kind.fileCleanupSweep"),
  schema_change: () => t("jobs.kind.schemaChange"),
  schema_create: () => t("jobs.kind.schemaCreate"),
  schema_delete: () => t("jobs.kind.schemaDelete"),
  schema_preview: () => t("jobs.kind.schemaPreview"),
};

// One sentence per code a failed job can carry (spec S8).
const codes: Record<string, () => string> = {
  document_deleted: () => t("jobs.error.documentDeleted"),
  not_scheduled_by_anyone: () => t("jobs.error.notScheduledByAnyone"),
  scheduler_removed: () => t("jobs.error.schedulerRemoved"),
  refused: () => t("jobs.error.refused"),
  invalid: () => t("jobs.error.invalid"),
  schema_changed: () => t("jobs.error.schemaChanged"),
  deferred_too_often: () => t("jobs.error.deferredTooOften"),
  lease_lost: () => t("jobs.error.leaseLost"),
  panicked: () => t("jobs.error.panicked"),
  fault: () => t("jobs.error.fault"),
  unknown_kind: () => t("jobs.error.unknownKind"),
  storage: () => t("jobs.error.storage"),
  busy: () => t("jobs.error.busy"),
};

// What each refusal of a Retry or Cancel means (jobs_api.rs retry, cancel); changed_since and
// a gone job (404) the page words itself, as they depend on the job.
const refusals: Record<string, () => string> = {
  not_failed: () => t("jobs.refused.notFailed"),
  not_retryable: () => t("jobs.refused.notRetryable"),
  newer_pending: () => t("jobs.refused.newerPending"),
  running: () => t("jobs.refused.running"),
  not_queued: () => t("jobs.refused.notQueued"),
  not_cancellable: () => t("jobs.refused.notCancellable"),
};

/** The kinds a `changed_since` refusal means a content type moved for. */
export const SCHEMA_KINDS = ["schema_change", "schema_create", "schema_delete"];

/** Every kind this admin has a name for, for the Kind filter. */
export const KINDS = Object.keys(kinds);

/** A job kind in words; one from a newer server shows as its raw name. */
export const kindLabel = (kind: string): string => (Object.hasOwn(kinds, kind) ? kinds[kind]() : kind);

/** Why a job failed, from its code; one this admin doesn't know gets a general line. */
export const jobErrorText = (code: string): string => (Object.hasOwn(codes, code) ? codes[code]() : t("jobs.error.unknown"));

/** A refused Retry or Cancel in words, from its code; undefined for a code this admin doesn't know. */
export const refusalText = (code: string): string | undefined => (Object.hasOwn(refusals, code) ? refusals[code]() : undefined);
