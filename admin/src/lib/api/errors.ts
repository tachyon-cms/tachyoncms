import { t } from "#lib/i18n/t.ts";

/** A failed API call: the server's problem+json answer, or `status: 0` when there was none. */
export class ApiError extends Error {
  status: number;
  title: string;
  detail: string;
  code?: string;
  errors: { path: string; message: string }[];
  requestId?: string;
  /** For a batch: the positions of the entries the refusal is about. */
  documents?: number[];
  /** The problem's other keys, such as a refusal's `preview` or `job`. */
  extra: Record<string, unknown>;

  constructor(init: Pick<ApiError, "status" | "title"> & Partial<Pick<ApiError, "detail" | "code" | "errors" | "requestId" | "documents" | "extra">>) {
    super(init.detail || init.title);
    this.name = "ApiError";
    this.status = init.status;
    this.title = init.title;
    this.detail = init.detail ?? "";
    this.code = init.code;
    this.errors = init.errors ?? [];
    this.requestId = init.requestId;
    this.documents = init.documents;
    this.extra = init.extra ?? {};
  }
}

const text = (v: unknown) => (typeof v === "string" ? v : undefined);

const isFieldError = (e: unknown): e is { path: string; message: string } =>
  typeof e === "object" && e !== null && "path" in e && "message" in e &&
  typeof e.path === "string" && typeof e.message === "string";

/** The `ApiError` for a non-2xx answer, from its status, headers and body text. */
export function toApiError(status: number, header: (name: string) => string | null, body: string): ApiError {
  let p: Record<string, unknown> = {};
  if (header("content-type")?.startsWith("application/problem+json")) {
    try {
      const parsed: unknown = JSON.parse(body);
      // Only an object is a problem; a string or an array would spread into nonsense.
      if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) p = parsed as Record<string, unknown>;
    } catch {
      // A broken body still leaves the status to report.
    }
  }
  const retry = header("retry-after")?.trim() ?? "";
  const seconds = /^\d+$/.test(retry) ? Number(retry) : 0;
  const busy = status === 503 && seconds > 0;
  return problemError(status, {
    ...p,
    // Kept for a caller that retries by itself, as the lock loop does.
    ...(busy ? { retryAfter: seconds } : {}),
    detail: busy ? t("errors.busy", { seconds }) : p.detail,
    requestId: text(p.requestId) ?? header("x-request-id") ?? undefined,
  });
}

/** The problem keys `ApiError` has fields for; the rest go to `extra`. */
const KNOWN = ["type", "title", "status", "detail", "code", "errors", "requestId", "documents"];

/** The `ApiError` for a problem object, whether a response's body or a failed job's result. */
export function problemError(status: number, problem: Record<string, unknown>): ApiError {
  const { title, detail, code, errors, requestId, documents } = problem;
  const extra = Object.fromEntries(Object.entries(problem).filter(([k]) => !KNOWN.includes(k)));
  return new ApiError({
    status,
    title: text(title) ?? t("errors.status", { status }),
    detail: text(detail),
    code: text(code),
    errors: Array.isArray(errors) ? errors.filter(isFieldError).map(({ path, message }) => ({ path, message })) : [],
    requestId: text(requestId),
    documents: Array.isArray(documents) && documents.every((n) => Number.isInteger(n)) ? (documents as number[]) : undefined,
    extra,
  });
}

/** The `ApiError` for a request that got no answer at all. */
export const networkError = () => new ApiError({ status: 0, title: t("errors.network") });
