import { goto } from "$app/navigation";
import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
import type { Query } from "#lib/api/where.ts";
import type { Form } from "#lib/form/form.svelte.ts";
import { sendFile } from "#lib/media/upload.ts";
import { lockHeaders } from "#lib/locks/lock.ts";
import { docHref } from "#lib/nav.ts";
import { held, heldRequest } from "#lib/session.svelte.ts";
import type { Diff, Schedule } from "./state.ts";

type Obj = Record<string, unknown>;
/** A blocks or rich text field also names the block types and upload collections whose rows
 * or nodes the user can't write: with none stored, `update` is true, and none may be added. */
type Answers = { read?: boolean; create?: boolean; update?: boolean; lockedBlocks?: string[]; lockedUploads?: string[] };
/** S5's answer for one document: `/api/access`'s entry with each "conditional" settled. */
export type DocAccess = { update?: boolean; delete?: boolean; publish?: boolean; readVersions?: boolean; readDrafts?: boolean; fields?: Record<string, Answers> };

/** What the create screen hands the edit screen when the save after its POST failed. */
export type Unsaved = App.PageState["unsaved"];

const docPath = (slug: string, id: string) => `/api/${slug}/${encodeURIComponent(id)}`;
const globalPath = (slug: string) => `/api/globals/${encodeURIComponent(slug)}`;

let moving: string | null = null;
/** Whether `to` is where Create is moving, while it does: the one navigation the leave
 * guard lets through. */
export const isCreateRedirect = (to: URL | undefined): boolean => !!to && moving !== null && to.pathname === moving;

/** A document as the edit screen opens it (D13), and what the caller may do with it (S5).
 * `published` when its draft is hidden from a caller who can't change it (an Author on
 * someone else's post): what they get is its published copy, to read. */
export async function loadDocument(
  slug: string,
  id: string,
  { draft, signal, global }: { draft: boolean; signal?: AbortSignal; global?: boolean },
): Promise<{ doc: Obj; access: DocAccess; published?: boolean }> {
  const path = global ? globalPath(slug) : docPath(slug, id);
  const read = (draft: boolean) => request<Obj>("GET", path, { query: { depth: 1, draft: draft || undefined }, signal });
  const asked = request<DocAccess>("GET", `${path}/access`, { signal });
  // Awaited below, or not needed once the document's read has failed.
  asked.catch(() => {});
  try {
    return { doc: await read(draft), access: await asked };
  } catch (err) {
    if (!draft || !(err instanceof ApiError && err.status === 404)) throw err;
    // A 404 here too when neither copy is the caller's to read.
    const access = await asked;
    if (access.update === true) throw err;
    return { doc: await read(false), access, published: true };
  }
}

/** Saves `form` (D15): a new document is posted and the screen moves to its id, an existing
 * one or a global is patched on the `updatedAt` it was loaded or last saved at (a global's
 * first save makes it). Throws what the API throws, leaving the form's values and dirty
 * state as they were. */
export async function save(
  form: Form,
  {
    slug,
    id,
    draft,
    global,
    publish: publishNew,
    autosave = false,
    file,
    onProgress = () => {},
    extra,
    state,
    signal,
  }: {
    slug: string;
    id?: string;
    draft: boolean;
    global?: boolean;
    /** On create, publishes the new document before the screen moves to it. */
    publish?: (id: string) => Promise<unknown>;
    /** An autosave: patched without recording a version (D15). */
    autosave?: boolean;
    /** On create in an upload collection, the file, sent with the fields as multipart. */
    file?: File | null;
    onProgress?: (loaded: number, total: number) => void;
    /** Keys kept outside the form (an account's email, role or password), sent with the first
     * write of a manual save only: the create's POST or the edit's PATCH. Never with the patches
     * after it, never with an autosave, never to a global. */
    extra?: Record<string, string>;
    /** On create, page state the new document's screen arrives with, or made from the
     * stored document. */
    state?: App.PageState | ((doc: Obj) => App.PageState);
    /** Aborts the write that carries `extra` (the create's POST, or the first PATCH): one held for
     * re-sign-in is then never sent after its screen has gone, with a password in it. */
    signal?: AbortSignal;
  },
): Promise<Obj> {
  if (global) return patch(form, globalPath(slug), draft, autosave);
  if (id === undefined) {
    const sent = form.beginSave();
    // Account keys aren't schema fields, so they can't clash with the form's keys.
    const json = { ...form.patch(), ...extra };
    const doc = (
      file ? await sendFile(slug, file, json, { onProgress, signal }) : await heldRequest<Obj & { id: string }>("POST", `/api/${slug}`, { json, signal })
    ) as Obj & { id: string };
    await form.markSaved(doc, sent);
    let unsaved: Unsaved;
    let published = false;
    try {
      // What was typed while it was on its way goes to the new document, so it isn't lost
      // and a second Create can't make a second one; the same for typing during the publish.
      while (form.dirty) await patch(form, docPath(slug, doc.id), draft);
      if (publishNew) {
        await publishNew(doc.id);
        published = true;
        while (form.dirty) await patch(form, docPath(slug, doc.id), draft);
      }
    } catch (err) {
      if (!(err instanceof ApiError)) throw err;
      // This screen goes either way, so the edit screen gets the typing and the refusal to show.
      const { status, title, detail, code, errors, requestId } = err;
      unsaved = {
        values: JSON.parse(JSON.stringify(form.values)) as Obj,
        updatedAt: form.updatedAt,
        error: { status, title, detail, code, errors, requestId },
      };
    }
    // The edit screen reads it back, as saved. `docHref` is built with resolve().
    moving = docHref(slug, doc.id);
    try {
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      await goto(moving, { replace: true, state: { ...(typeof state === "function" ? state(doc) : state), created: true, unsaved, published: published || undefined } });
    } finally {
      moving = null;
    }
    return doc;
  }
  return patch(form, docPath(slug, id), draft, autosave, autosave ? undefined : extra, extra && !autosave ? signal : undefined);
}

/** A save's headers: the `updatedAt` it goes on, when known (without one no precondition can
 * be right), and the edit screen's lock (D9), when it holds one. Read at each send, so a write
 * held over a re-sign-in carries the token a renew took meanwhile. */
const writeHeaders = (form: Form, o?: { signal?: AbortSignal; onHold?: () => void }) => {
  // The `updatedAt` the changes were made on, and the lock, taken now; the token is read at the send.
  const at = form.updatedAt;
  const lock = lockHeaders(o);
  return async (): Promise<Record<string, string>> => ({ ...(at ? { "tachyon-if-updated-at": at } : {}), ...(await lock()) });
};

async function patch(form: Form, path: string, draft: boolean, autosave = false, extra?: Record<string, string>, signal?: AbortSignal): Promise<Obj> {
  const sent = form.beginSave();
  const json = { ...form.patch(), ...extra };
  const headers = writeHeaders(form, { signal });
  const answer = await heldRequest<Obj>("PATCH", path, { json, headers, query: autosave ? { autosave: true } : undefined, signal });
  await form.markSaved(answer, sent, () => request<Obj>("GET", path, { query: { depth: 1, draft: draft || undefined } }));
  return answer;
}

/** Replaces document `id`'s file (D18): a multipart PATCH carrying the form's unsaved changes
 * as `_data`, on the `updatedAt` the form holds, taken as a save. The server works out the new
 * filename, type, size and sizes, which the answer brings; none is ever sent. */
export async function replaceFile(
  form: Form,
  { slug, id, draft = false }: { slug: string; id: string; draft?: boolean },
  file: File,
  opts: { onProgress: (loaded: number, total: number) => void; signal?: AbortSignal; onHold?: () => void },
): Promise<Obj> {
  const sent = form.beginSave();
  const headers = writeHeaders(form, opts);
  const answer = await sendFile(slug, file, form.patch(), { ...opts, id, headers });
  await form.markSaved(answer, sent, () => request<Obj>("GET", docPath(slug, id), { query: { depth: 1, draft: draft || undefined } }));
  return answer;
}

/** Edits document `id`'s image (crop, focal point): a PATCH with `uploadEdits` beside the form's
 * unsaved changes, on the `updatedAt` the form holds, taken as a save. The server makes a new
 * file and its sizes, waited for, and sets the focal fields; the answer brings them. */
export async function editImage(
  form: Form,
  { slug, id, draft = false }: { slug: string; id: string; draft?: boolean },
  uploadEdits: Obj,
  opts: { onHold?: () => void } = {},
): Promise<Obj> {
  const sent = form.beginSave();
  const headers = writeHeaders(form, opts);
  const path = docPath(slug, id);
  const json = { ...form.patch(), uploadEdits };
  const answer = await held(() => request<Obj>("PATCH", path, { json, headers, query: { wait: true } }), path, opts);
  await form.markSaved(answer, sent, () => request<Obj>("GET", path, { query: { depth: 1, draft: draft || undefined } }));
  return answer;
}

/** Which document the publishing calls act on: a collection's, or a global. */
export type Target = { slug: string; id?: string; global?: boolean };
export const pathOf = ({ slug, id, global }: Target) => (global ? globalPath(slug) : docPath(slug, id ?? ""));

/** A write that isn't a save (publish, unpublish), taken as one: its answer is the new
 * baseline and `updatedAt`, so the next save's precondition holds (D15). */
async function written(form: Form, target: Target, send: () => Promise<Obj>): Promise<Obj> {
  // The answer becomes the form's values, keeping only what changes after this point: typing
  // not yet saved would be replaced by the stored draft, so the caller saves it first.
  if (form.dirty) throw new Error("save the form before publishing or unpublishing");
  const sent = form.beginSave();
  const answer = await send();
  await form.markSaved(answer, sent, () => request<Obj>("GET", pathOf(target), { query: { depth: 1, draft: true } }));
  return answer;
}

/** Publishes the draft as stored, on the `updatedAt` the form holds; the caller saves first. */
export const publish = (form: Form, target: Target): Promise<Obj> =>
  written(form, target, () =>
    heldRequest<Obj>("POST", `${pathOf(target)}/publish`, { json: form.updatedAt ? { updatedAt: form.updatedAt } : {}, headers: lockHeaders() }),
  );

/** Takes the published copy down; the answer is the draft. */
export const unpublish = (form: Form, target: Target): Promise<Obj> =>
  written(form, target, () => heldRequest<Obj>("POST", `${pathOf(target)}/unpublish`, { headers: lockHeaders() }));

/** Sets or cancels either time. It never moves `updatedAt` (neither the job nor the version a
 * publish time records touches the document), so the form is left as it is. */
export const putSchedule = (target: Target, times: Partial<Schedule>): Promise<Schedule> =>
  heldRequest<Schedule>("PUT", `${pathOf(target)}/schedule`, { json: times, headers: lockHeaders() });

/** Cancels both times. */
export async function cancelSchedule(target: Target): Promise<void> {
  await heldRequest("DELETE", `${pathOf(target)}/schedule`, { headers: lockHeaders() });
}

/** What's scheduled for the document. */
export const getSchedule = (target: Target, signal?: AbortSignal): Promise<Schedule> =>
  request<Schedule>("GET", `${pathOf(target)}/schedule`, { signal });

/** Whether the draft differs from the published copy (a draft save never changes `status`). */
export const diffOf = (target: Target, signal?: AbortSignal): Promise<Diff> =>
  request<Diff>("GET", `${pathOf(target)}/diff`, { query: { from: "published", to: "draft" }, signal });

/** The document as stored now, as the edit screen reads it: after a stale answer (D15), or in
 * the shape `query` asks for (a join's next page). */
export const readDoc = (target: Target, draft: boolean, query: Query = { depth: 1 }): Promise<Obj> =>
  request<Obj>("GET", pathOf(target), { query: { ...query, draft: draft || undefined } });

/** A new document's first autosave (D15): posted as a draft, and what S5 says the caller may
 * do with it now that it's stored. The screen stays; the caller moves the address. */
export async function createDraft(form: Form, slug: string): Promise<{ doc: Obj & { id: string }; access: DocAccess | null }> {
  const sent = form.beginSave();
  const doc = await heldRequest<Obj & { id: string }>("POST", `/api/${slug}`, { json: form.patch() });
  await form.markSaved(doc, sent);
  const access = await request<DocAccess>("GET", `${docPath(slug, doc.id)}/access`).catch(() => null);
  return { doc, access };
}
