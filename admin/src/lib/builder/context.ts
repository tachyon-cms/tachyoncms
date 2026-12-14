import { getContext, setContext } from "svelte";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import type { Target } from "./moves.ts";

/** What every row of the field list shares with the builder around it. */
export type BuilderContext = {
  readonly world: SchemaEntry[];
  /** The content type's name, which the top of the list goes by ("Posts"). */
  readonly name: string;
  /** The client checks' messages for a row (D14). */
  errorsOf(f: Field): string[];
  /** The ids of the rules those messages are for, so a control finds its own. */
  rulesOf(f: Field): string[];
  /** Whether `f` is a stored field where it stands (D3): not new, not moved to another level. */
  isKept(f: Field): boolean;
  /** The stored name a saved field had, when it's been renamed (D13). */
  renamedFrom(f: Field): string | undefined;
  /** A new field's name, when a removed field at its place stored values under it (D13). */
  usesStored(f: Field): string | undefined;
  /** Says `text` in the polite live region. */
  say(text: string): void;
  /** A row's key, the same for a field wherever it moves. */
  keyOf(f: Field): number;
  /** The field a row's key stands for. */
  fieldOf(key: number): Field | undefined;
  /** Focuses `act` in `f`'s row once drawn (`toggle`, `up`, `down`, `label`), else `or`, else
   * the row's button; for a removed field, its Undo. */
  focus(f: Field, act: string, or?: string): void;
  /** A change is running: nothing may edit the draft, not even what isn't a form control. */
  readonly locked: boolean;
  /** The field being dragged, and the row it would land before or after. */
  drag: { field: Field; over?: Field; after?: boolean; to?: Target } | null;
  /** The field whose More menu is open: one at a time. */
  menu: Field | null;
};

const KEY = Symbol("builder");
export const setBuilder = (c: BuilderContext) => setContext(KEY, c);
export const builder = () => getContext<BuilderContext>(KEY);
