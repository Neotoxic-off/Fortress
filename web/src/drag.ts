import { element, isTyping } from "./dom.js";
import { tileIdAt } from "./grid.js";
import { TRASH, withDescendants, type Location, type NodeId, type VaultNode } from "./model.js";

/** Pixels the pointer travels before a press becomes a drag, so clicks stay clicks. */
const DRAG_THRESHOLD: number = 6;
/** Keeps the drag label clear of the pointer. */
const GHOST_OFFSET: number = 14;
const DROP_TARGET_CLASS: string = "is-drop-target";

export interface DropCheck {
  /** What is outside the Trash. */
  readonly nodes: readonly VaultNode[];
  readonly moving: ReadonlySet<NodeId>;
  readonly target: Location;
}

export interface DragItems {
  readonly ids: ReadonlySet<NodeId>;
  /** What the label under the pointer says: a name, or "3 items". */
  readonly label: string;
}

export interface DropSpot {
  /** Highlighted while the pointer is over it. */
  readonly element: HTMLElement;
  readonly location: Location;
}

export interface DragHooks {
  /** What a drag that starts on the item `id` carries; null refuses the drag. */
  readonly start: (id: NodeId) => DragItems | null;
  /** Where a drop on `target` would land, or null where `moving` cannot go. */
  readonly spotAt: (target: Element, moving: ReadonlySet<NodeId>) => DropSpot | null;
  readonly drop: (ids: ReadonlySet<NodeId>, location: Location) => void;
}

interface Press {
  readonly id: NodeId;
  readonly x: number;
  readonly y: number;
}

/**
 * True when dropping `moving` on `target` would move something: the Trash takes anything,
 * a folder takes items from elsewhere but never itself or a folder holding it.
 */
export function canDrop(check: DropCheck): boolean {
  const { nodes, moving, target }: DropCheck = check;
  if (moving.size === 0) return false;
  if (target === TRASH) return true;
  if (target !== null) {
    const isFolder: boolean = nodes.some(
      (node: VaultNode) => node.id === target && node.kind === "folder",
    );
    if (!isFolder || withDescendants(nodes, moving).has(target)) return false;
  }
  return nodes.some((node: VaultNode) => moving.has(node.id) && node.parent !== target);
}

/**
 * Drags items with the pointer, not HTML drag and drop: the native window takes every
 * HTML drag as a file drop from outside, which would show the import overlay.
 */
export class PointerDrag {
  private readonly source: HTMLElement;
  private readonly hooks: DragHooks;
  private press: Press | null = null;
  private moving: DragItems | null = null;
  private ghost: HTMLElement | null = null;
  private spot: DropSpot | null = null;
  /** The click that ends a drag must not select what is under the pointer. */
  private swallowClick: boolean = false;

  public constructor(source: HTMLElement, hooks: DragHooks) {
    this.source = source;
    this.hooks = hooks;
    source.addEventListener("pointerdown", (event: PointerEvent) => {
      this.onDown(event);
    });
    source.addEventListener("dragstart", (event: DragEvent) => {
      event.preventDefault();
    });
    source.addEventListener("pointermove", (event: PointerEvent) => {
      this.onMove(event);
    });
    source.addEventListener("pointerup", () => {
      this.onUp();
    });
    source.addEventListener("pointercancel", () => {
      this.end();
    });
    // Capturing, Escape cancels the drag before it can clear the selection.
    window.addEventListener(
      "keydown",
      (event: KeyboardEvent) => {
        this.onKey(event);
      },
      true,
    );
    window.addEventListener(
      "click",
      (event: MouseEvent) => {
        this.onClick(event);
      },
      true,
    );
  }

  private onDown(event: PointerEvent): void {
    this.swallowClick = false;
    // A finger that moves scrolls the page.
    const grabs: boolean = event.button === 0 && event.pointerType !== "touch";
    const id: NodeId | null = grabs && !isTyping(event.target) ? tileIdAt(event.target) : null;
    this.press = id === null ? null : { id, x: event.clientX, y: event.clientY };
  }

  private onMove(event: PointerEvent): void {
    if (this.moving === null) this.begin(event);
    else this.follow(event);
  }

  private begin(event: PointerEvent): void {
    const press: Press | null = this.press;
    if (press === null) return;
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) < DRAG_THRESHOLD) return;
    this.press = null;
    this.moving = this.hooks.start(press.id);
    if (this.moving === null) return;
    // Captured, the release reaches the grid even outside the window.
    this.source.setPointerCapture(event.pointerId);
    this.ghost = element("div", "drag-ghost", this.moving.label);
    document.body.append(this.ghost);
    document.body.classList.add("is-dragging");
    this.follow(event);
  }

  private follow(event: PointerEvent): void {
    const x: string = String(event.clientX + GHOST_OFFSET);
    const y: string = String(event.clientY + GHOST_OFFSET);
    this.ghost?.style.setProperty("translate", `${x}px ${y}px`);
    const under: Element | null = document.elementFromPoint(event.clientX, event.clientY);
    const moving: DragItems | null = this.moving;
    this.highlight(under === null || moving === null ? null : this.hooks.spotAt(under, moving.ids));
  }

  private highlight(spot: DropSpot | null): void {
    if (this.spot?.element !== spot?.element) {
      this.spot?.element.classList.remove(DROP_TARGET_CLASS);
      spot?.element.classList.add(DROP_TARGET_CLASS);
    }
    this.spot = spot;
  }

  private onUp(): void {
    this.press = null;
    const { moving, spot }: this = this;
    if (moving === null) return;
    this.swallowClick = true;
    this.end();
    if (spot !== null) this.hooks.drop(moving.ids, spot.location);
  }

  private onKey(event: KeyboardEvent): void {
    if (this.moving === null || event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    this.swallowClick = true;
    this.end();
  }

  private onClick(event: MouseEvent): void {
    if (!this.swallowClick) return;
    this.swallowClick = false;
    event.preventDefault();
    event.stopPropagation();
  }

  private end(): void {
    this.press = null;
    this.highlight(null);
    this.ghost?.remove();
    this.ghost = null;
    this.moving = null;
    document.body.classList.remove("is-dragging");
  }
}
