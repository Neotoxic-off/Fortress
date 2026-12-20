import { clickSelection, selectOnly, type NodeId, type Selection } from "./model.js";

/** What an arrow key does to the selection: replace it, extend it (Shift) or leave it (Ctrl). */
export type KeyMove = "select" | "extend" | "focus";

export interface NavigationRequest {
  readonly key: string;
  /** Index of the active item; -1 when there is none. */
  readonly index: number;
  readonly length: number;
  /** Items per row; 1 in the list view. */
  readonly columns: number;
  /** The list view moves only up and down. */
  readonly list: boolean;
}

export interface ModifierState {
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
}

export interface KeySelection {
  readonly selection: Selection;
  /** Every listed id, in screen order. */
  readonly order: readonly NodeId[];
  /** The item the key moved to. */
  readonly target: NodeId;
  readonly move: KeyMove;
}

type Step = (index: number, last: number, columns: number) => number;

const LIST_KEYS: ReadonlySet<string> = new Set(["Home", "End", "ArrowUp", "ArrowDown"]);

/** Down from the last full row lands on the last item, as long as there is a row below. */
function stepDown(index: number, last: number, columns: number): number {
  if (index + columns <= last) return index + columns;
  return Math.floor(index / columns) < Math.floor(last / columns) ? last : index;
}

const STEPS: Readonly<Record<string, Step>> = {
  Home: (): number => 0,
  End: (_index: number, last: number): number => last,
  ArrowLeft: (index: number): number => Math.max(0, index - 1),
  ArrowRight: (index: number, last: number): number => Math.min(last, index + 1),
  ArrowUp: (index: number, _last: number, columns: number): number =>
    index >= columns ? index - columns : index,
  ArrowDown: stepDown,
};

/** Items in the first row of a grid, from the top offset of every item in order. */
export function columnCount(tops: readonly number[]): number {
  const [first] = tops;
  const firstOutside = tops.findIndex((top: number) => top !== first);
  return Math.max(1, firstOutside < 0 ? tops.length : firstOutside);
}

/** Index a navigation key moves the active item to; null when the key does not navigate. */
export function targetIndex(request: NavigationRequest): number | null {
  const step = STEPS[request.key];
  if (step === undefined || request.length === 0) return null;
  if (request.list && !LIST_KEYS.has(request.key)) return null;
  const last = request.length - 1;
  if (request.index < 0) return request.key === "End" ? last : 0;
  return step(Math.min(request.index, last), last, Math.max(1, request.columns));
}

/** Shift extends the selection; Ctrl or Cmd only moves the focus. */
export function keyMove(press: ModifierState): KeyMove {
  if (press.shiftKey) return "extend";
  return press.ctrlKey || press.metaKey ? "focus" : "select";
}

export function selectionAfterKey(change: KeySelection): Selection {
  switch (change.move) {
    case "select":
      return selectOnly(change.target);
    case "extend":
      return clickSelection(change.selection, change.order, change.target, {
        toggle: false,
        range: true,
      });
    case "focus":
      return change.selection;
  }
}
