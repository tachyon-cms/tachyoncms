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

  constructor(init: Pick<ApiError, "status" | "title"> & Partial<Pick<ApiError, "detail" | "code" | "errors" | "requestId" | "documents">>) {
    super(init.detail || init.title);
    this.name = "ApiError";
    this.status = init.status;
    this.title = init.title;
    this.detail = init.detail ?? "";
    this.code = init.code;
    this.errors = init.errors ?? [];
    this.requestId = init.requestId;
    this.documents = init.documents;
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
      p = JSON.parse(body) ?? {};
    } catch {
      // A broken body still leaves the status to report.
    }
  }
  const retry = header("retry-after")?.trim() ?? "";
  const seconds = /^\d+$/.test(retry) ? Number(retry) : 0;
  const busy = status === 503 && seconds > 0;
  return new ApiError({
    status,
    title: text(p.title) ?? t("errors.status", { status }),
    detail: busy ? t("errors.busy", { seconds }) : text(p.detail),
    code: text(p.code),
    errors: Array.isArray(p.errors) ? p.errors.filter(isFieldError).map(({ path, message }) => ({ path, message })) : [],
    requestId: text(p.requestId) ?? header("x-request-id") ?? undefined,
    documents: Array.isArray(p.documents) && p.documents.every((n) => Number.isInteger(n)) ? (p.documents as number[]) : undefined,
  });
}

/** The `ApiError` for a request that got no answer at all. */
export const networkError = () => new ApiError({ status: 0, title: t("errors.network") });
