/**
 * What each particle of a background is a copy of: a picture of web/art, or a light effect. Each
 * is drawn once, in a square from -0.5 to 0.5.
 */

export type EffectName = "dot" | "glow" | "confetti" | "drop" | "spark";

export type Pen = CanvasRenderingContext2D;

type Painter = (pen: Pen, color: string) => void;

const TURN: number = Math.PI * 2;
/** Large enough for the largest sprite on a dense screen. */
const SPRITE_PIXELS: number = 128;

function drawDot(pen: Pen): void {
  pen.beginPath();
  pen.arc(0, 0, 0.42, 0, TURN);
  pen.fill();
}

function drawGlow(pen: Pen, color: string): void {
  const light: CanvasGradient = pen.createRadialGradient(0, 0, 0, 0, 0, 0.5);
  light.addColorStop(0, "#ffffff");
  light.addColorStop(0.16, color);
  light.addColorStop(1, "transparent");
  pen.fillStyle = light;
  pen.fillRect(-0.5, -0.5, 1, 1);
}

const EFFECTS: Readonly<Record<EffectName, Painter>> = {
  dot: drawDot,
  glow: drawGlow,
  confetti: (pen: Pen): void => {
    pen.fillRect(-0.42, -0.2, 0.84, 0.4);
  },
  drop: (pen: Pen): void => {
    pen.fillRect(-0.02, -0.5, 0.04, 1);
  },
  /** Thicker at its head, on the right: the way a spark flies. */
  spark: (pen: Pen): void => {
    pen.fill(new Path2D("M-.5 0 L.36 -.09 A.09 .09 0 0 1 .36 .09 Z"));
  },
};

export function penOf(canvas: HTMLCanvasElement): Pen {
  const pen: Pen | null = canvas.getContext("2d");
  if (pen === null) throw new Error("This window cannot draw the animated background.");
  return pen;
}

function drawn(paint: (pen: Pen) => void): HTMLCanvasElement {
  const canvas: HTMLCanvasElement = document.createElement("canvas");
  canvas.width = SPRITE_PIXELS;
  canvas.height = SPRITE_PIXELS;
  const pen: Pen = penOf(canvas);
  pen.scale(SPRITE_PIXELS, SPRITE_PIXELS);
  pen.translate(0.5, 0.5);
  paint(pen);
  return canvas;
}

export function effectSprite(name: EffectName, color: string): HTMLCanvasElement {
  return drawn((pen: Pen) => {
    pen.fillStyle = color;
    EFFECTS[name](pen, color);
  });
}

/** The picture fitted in the square, its proportions kept. */
export function pictureSprite(image: HTMLImageElement): HTMLCanvasElement {
  const longest: number = Math.max(image.naturalWidth, image.naturalHeight, 1);
  const [width, height]: [number, number] = [
    image.naturalWidth / longest,
    image.naturalHeight / longest,
  ];
  return drawn((pen: Pen) => {
    pen.drawImage(image, -width / 2, -height / 2, width, height);
  });
}
