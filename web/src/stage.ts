/** Draws the animated background of the window. */

import { artworks } from "./art.js";
import { drawAurora } from "./aurora.js";
import { required } from "./dom.js";
import {
  burstAt,
  driftAt,
  particleCount,
  SCENES,
  type Layer,
  type Placed,
  type Scene,
  type SceneName,
  type Size,
} from "./scenes.js";
import { type EffectName, effectSprite, penOf, type Pen, pictureSprite } from "./sprites.js";
import { reportError } from "./toast.js";

/** Smooth for things this slow, and half the work of a screen's own rate. */
const FRAME_MILLISECONDS: number = 32;
/** More pixels than this cost time and show nothing more. */
const MOST_DENSITY: number = 2;
/** The moment a still background shows: everything is spread out by then. */
const STILL_SECONDS: number = 21.5;
const REDUCED_MOTION: string = "(prefers-reduced-motion: reduce)";

/** Every picture a scene may show: its landscapes, then its shapes. */
function artOf(name: SceneName): string[] {
  const shapes: string[] = SCENES[name].layers.flatMap((layer: Layer) =>
    layer.kind === "drift" ? layer.art : [],
  );
  return [groundOf(name), skyOf(name), ...shapes];
}

function groundOf(name: SceneName): string {
  return `${name}-ground`;
}

function skyOf(name: SceneName): string {
  return `${name}-sky`;
}

export class SceneStage {
  private readonly still: HTMLCanvasElement = required("scene-backdrop", HTMLCanvasElement);
  private readonly moving: HTMLCanvasElement = required("scene-particles", HTMLCanvasElement);
  private readonly sprites: Map<string, HTMLCanvasElement> = new Map<string, HTMLCanvasElement>();
  private readonly reducedMotion: MediaQueryList = window.matchMedia(REDUCED_MOTION);
  private pictures: ReadonlyMap<string, HTMLImageElement> = new Map<string, HTMLImageElement>();
  private name: SceneName = "none";
  private isAnimated: boolean = true;
  private isDark: boolean = true;
  private size: Size = { width: 0, height: 0 };
  private frame: number | null = null;
  private lastFrame: number = 0;
  /** Seconds played: a pause does not make everything jump when it ends. */
  private played: number = STILL_SECONDS;

  /** `isCovered` tells when something hides the background, such as the viewer. */
  public constructor(private readonly isCovered: () => boolean) {
    new ResizeObserver(() => {
      this.redraw();
    }).observe(document.documentElement);
    for (const event of ["focus", "blur"]) {
      window.addEventListener(event, () => {
        this.resume();
      });
    }
    document.addEventListener("visibilitychange", () => {
      this.resume();
    });
    this.reducedMotion.addEventListener("change", () => {
      this.redraw();
    });
  }

  public show(name: SceneName, isAnimated: boolean): void {
    this.name = name;
    this.isAnimated = isAnimated;
    this.sprites.clear();
    document.documentElement.toggleAttribute("data-scene", name !== "none");
    this.redraw();
    if (name !== "none") void this.loadPictures(name).catch(reportError);
  }

  private async loadPictures(name: SceneName): Promise<void> {
    const pictures: ReadonlyMap<string, HTMLImageElement> = await artworks(artOf(name));
    if (this.name !== name) return;
    this.pictures = pictures;
    this.sprites.clear();
    this.redraw();
  }

  private redraw(): void {
    this.size = { width: window.innerWidth, height: window.innerHeight };
    this.isDark = getComputedStyle(document.documentElement).colorScheme !== "light";
    const scene: Scene = SCENES[this.name];
    const pen: Pen = this.cleared(this.still);
    if (scene.aurora === true) drawAurora(pen, this.size, this.isDark);
    this.drawLandscape(pen, skyOf(this.name), () => 0);
    this.drawLandscape(
      pen,
      groundOf(this.name),
      (picture: HTMLImageElement) => this.size.height - picture.naturalHeight,
    );
    this.cleared(this.moving);
    this.drawParticles();
    this.resume();
  }

  /** A picture side by side with itself, as wide as the window. */
  private drawLandscape(
    pen: Pen,
    name: string,
    topOf: (picture: HTMLImageElement) => number,
  ): void {
    const picture: HTMLImageElement | undefined = this.pictures.get(name);
    if (picture === undefined || picture.naturalWidth === 0) return;
    for (let x: number = 0; x < this.size.width; x += picture.naturalWidth) {
      pen.drawImage(picture, x, topOf(picture));
    }
  }

  /** The canvas made as large as the window, which also empties it. */
  private cleared(canvas: HTMLCanvasElement): Pen {
    const density: number = Math.min(window.devicePixelRatio, MOST_DENSITY);
    canvas.width = Math.round(this.size.width * density);
    canvas.height = Math.round(this.size.height * density);
    const pen: Pen = penOf(canvas);
    pen.scale(density, density);
    return pen;
  }

  private get isMoving(): boolean {
    return (
      this.isAnimated &&
      SCENES[this.name].layers.length > 0 &&
      !this.reducedMotion.matches &&
      !document.hidden &&
      document.hasFocus()
    );
  }

  /** Runs while there is something to move and someone to see it. */
  private resume(): void {
    if (this.frame !== null || !this.isMoving) return;
    this.lastFrame = performance.now();
    this.frame = requestAnimationFrame(this.step);
  }

  private readonly step = (now: number): void => {
    this.frame = this.isMoving ? requestAnimationFrame(this.step) : null;
    const elapsed: number = now - this.lastFrame;
    if (elapsed < FRAME_MILLISECONDS) return;
    this.lastFrame = now;
    if (this.isCovered()) return;
    this.played += Math.min(elapsed, FRAME_MILLISECONDS * 4) / 1000;
    this.drawParticles();
  };

  private drawParticles(): void {
    const pen: Pen = penOf(this.moving);
    pen.clearRect(0, 0, this.size.width, this.size.height);
    for (const layer of SCENES[this.name].layers) {
      const colors: readonly string[] = this.isDark ? layer.dark : layer.light;
      for (const placed of this.placedOf(layer)) {
        this.drawOne(pen, placed, this.spriteOf(layer, placed.pick, colors));
      }
    }
    pen.resetTransform();
    const density: number = this.moving.width / Math.max(this.size.width, 1);
    pen.scale(density, density);
    pen.globalAlpha = 1;
  }

  private placedOf(layer: Layer): Placed[] {
    if (layer.kind === "bursts") {
      return Array.from({ length: layer.shells }, (_: unknown, index: number) =>
        burstAt(layer, index, this.played, this.size),
      ).flat();
    }
    return Array.from({ length: particleCount(layer, this.size) }, (_: unknown, index: number) =>
      driftAt(layer, index, this.played, this.size),
    );
  }

  private drawOne(pen: Pen, placed: Placed, sprite: HTMLCanvasElement): void {
    const density: number = this.moving.width / Math.max(this.size.width, 1);
    const scale: number = placed.size * density;
    const [cos, sin]: [number, number] = [Math.cos(placed.angle), Math.sin(placed.angle)];
    pen.setTransform(
      cos * scale,
      sin * scale,
      -sin * scale,
      cos * scale,
      placed.x * density,
      placed.y * density,
    );
    pen.globalAlpha = placed.alpha;
    pen.drawImage(sprite, -0.5, -0.5, 1, 1);
  }

  private spriteOf(layer: Layer, pick: number, colors: readonly string[]): HTMLCanvasElement {
    const art: readonly string[] = layer.kind === "drift" ? layer.art : [];
    const name: string = art[pick % Math.max(art.length, 1)] ?? "";
    const picture: HTMLImageElement | undefined = this.pictures.get(name);
    if (picture !== undefined) return this.kept(name, () => pictureSprite(picture));
    const effect: EffectName = layer.kind === "drift" ? layer.effect : "spark";
    const color: string = colors[pick % colors.length] ?? "#ffffff";
    return this.kept(`${effect} ${color}`, () => effectSprite(effect, color));
  }

  private kept(key: string, draw: () => HTMLCanvasElement): HTMLCanvasElement {
    const known: HTMLCanvasElement | undefined = this.sprites.get(key);
    if (known !== undefined) return known;
    const drawn: HTMLCanvasElement = draw();
    this.sprites.set(key, drawn);
    return drawn;
  }
}
