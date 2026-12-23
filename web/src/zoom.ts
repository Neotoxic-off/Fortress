/** How the photo is drawn: `scale` times its fitted size, moved by `x` and `y` pixels. */
export interface Zoom {
  readonly scale: number;
  readonly x: number;
  readonly y: number;
}

export interface Size {
  readonly width: number;
  readonly height: number;
}

/** Pixels from the center of the fitted, unmoved photo. */
export interface Point {
  readonly x: number;
  readonly y: number;
}

export interface Frame {
  /** The photo at its fitted size. */
  readonly photo: Size;
  /** The stage the photo is shown in. */
  readonly view: Size;
}

interface Pan {
  readonly from: Point;
  readonly start: Zoom;
}

export const FIT: Zoom = { scale: 1, x: 0, y: 0 };
/** Zooming in stops at 8 times the fitted size, or at 100% when that is larger. */
export const MAX_SCALE: number = 8;
/** One press of + or -. */
export const KEY_ZOOM_FACTOR: number = 1.25;
/** Per pixel of wheel travel. */
const WHEEL_RATE: number = 0.002;
const CENTER: Point = { x: 0, y: 0 };

export function clampScale(scale: number, limit: number): number {
  return Math.min(Math.max(1, limit), Math.max(1, scale));
}

/** Scales to `scale` while the photo point under `point` stays under it. */
export function zoomAt(zoom: Zoom, scale: number, point: Point): Zoom {
  const ratio: number = scale / zoom.scale;
  return {
    scale,
    x: point.x - ratio * (point.x - zoom.x),
    y: point.y - ratio * (point.y - zoom.y),
  };
}

function clampAxis(offset: number, photo: number, view: number): number {
  const limit: number = Math.max(0, (photo - view) / 2);
  if (limit === 0) return 0;
  return Math.min(limit, Math.max(-limit, offset));
}

/** Keeps the photo over the view: it moves only along an axis where it is larger than the view. */
export function clampPan(zoom: Zoom, frame: Frame): Zoom {
  return {
    scale: zoom.scale,
    x: clampAxis(zoom.x, zoom.scale * frame.photo.width, frame.view.width),
    y: clampAxis(zoom.y, zoom.scale * frame.photo.height, frame.view.height),
  };
}

/** Double-click: back to fit when zoomed, else to 100% (`actual` times the fitted size). */
export function toggledScale(scale: number, actual: number): number {
  return scale > 1 ? 1 : Math.max(1, actual);
}

export function wheelFactor(deltaY: number): number {
  return Math.exp(-deltaY * WHEEL_RATE);
}

/** Zoom and pan of the photo on the viewer stage. */
export class PhotoZoom {
  private readonly photo: HTMLImageElement;
  private readonly view: HTMLElement;
  private zoom: Zoom = FIT;
  /** Where + and - zoom around: the pointer over the photo, else its center. */
  private pointer: Point = CENTER;
  private pan: Pan | null = null;

  public constructor(photo: HTMLImageElement, view: HTMLElement) {
    this.photo = photo;
    this.view = view;
    photo.addEventListener("dblclick", (event: MouseEvent) => {
      this.zoomTo(toggledScale(this.zoom.scale, this.actualScale()), this.pointAt(event));
    });
    photo.addEventListener(
      "wheel",
      (event: WheelEvent) => {
        this.onWheel(event);
      },
      { passive: false },
    );
    photo.addEventListener("pointerleave", () => {
      this.pointer = CENTER;
    });
    photo.addEventListener("dragstart", (event: DragEvent) => {
      event.preventDefault();
    });
    this.wirePan();
  }

  public zoomBy(factor: number): void {
    this.zoomTo(this.zoom.scale * factor, this.pointer);
  }

  public reset(): void {
    this.apply(FIT);
  }

  private wirePan(): void {
    this.photo.addEventListener("pointerdown", (event: PointerEvent) => {
      if (event.button !== 0 || this.zoom.scale <= 1) return;
      this.photo.setPointerCapture(event.pointerId);
      this.pan = { from: { x: event.clientX, y: event.clientY }, start: this.zoom };
      this.photo.classList.add("is-panning");
    });
    this.photo.addEventListener("pointermove", (event: PointerEvent) => {
      this.pointer = this.pointAt(event);
      this.panTo(event);
    });
    for (const type of ["pointerup", "pointercancel"] as const) {
      this.photo.addEventListener(type, () => {
        this.pan = null;
        this.photo.classList.remove("is-panning");
      });
    }
  }

  private panTo(event: PointerEvent): void {
    if (this.pan === null) return;
    const { from, start }: Pan = this.pan;
    this.apply({
      ...start,
      x: start.x + event.clientX - from.x,
      y: start.y + event.clientY - from.y,
    });
  }

  private onWheel(event: WheelEvent): void {
    if (!event.ctrlKey) return;
    // Ctrl+wheel would otherwise zoom the whole page.
    event.preventDefault();
    this.zoomTo(this.zoom.scale * wheelFactor(event.deltaY), this.pointAt(event));
  }

  private zoomTo(scale: number, point: Point): void {
    const limit: number = Math.max(MAX_SCALE, this.actualScale());
    this.apply(zoomAt(this.zoom, clampScale(scale, limit), point));
  }

  private apply(zoom: Zoom): void {
    const frame: Frame = {
      photo: { width: this.photo.offsetWidth, height: this.photo.offsetHeight },
      view: { width: this.view.clientWidth, height: this.view.clientHeight },
    };
    this.zoom = clampPan(zoom, frame);
    const { scale, x, y }: Zoom = this.zoom;
    this.photo.style.setProperty(
      "transform",
      `translate(${String(x)}px, ${String(y)}px) scale(${String(scale)})`,
    );
    this.photo.classList.toggle("is-zoomed", scale > 1);
  }

  /** 100% as a multiple of the fitted size; 1 until the photo has loaded. */
  private actualScale(): number {
    const fitted: number = this.photo.offsetWidth;
    return fitted > 0 && this.photo.naturalWidth > 0 ? this.photo.naturalWidth / fitted : 1;
  }

  /** The event's position from the center of the fitted photo, before the current move. */
  private pointAt(event: MouseEvent): Point {
    const box: DOMRect = this.photo.getBoundingClientRect();
    return {
      x: event.clientX - (box.left + box.width / 2) + this.zoom.x,
      y: event.clientY - (box.top + box.height / 2) + this.zoom.y,
    };
  }
}
