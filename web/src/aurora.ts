import type { Size } from "./scenes.js";
import type { Pen } from "./sprites.js";

const COLORS: readonly string[] = ["#4be3a8", "#5fb8ff", "#b48cff"];
const STRIP: number = 3;

/** Bands of light, each made of thin strips that end softly. */
export function drawAurora(pen: Pen, { width, height }: Size, isDark: boolean): void {
  const tall: number = height * 0.36;
  for (const [index, color] of COLORS.entries()) {
    const middle: number = height * (0.2 + index * 0.13);
    for (let x: number = 0; x < width; x += STRIP) {
      const part: number = x / width;
      const y: number = middle + Math.sin(part * 5 + index * 2) * 60 + Math.sin(part * 13) * 14;
      const light: CanvasGradient = pen.createLinearGradient(0, y - tall / 2, 0, y + tall / 3);
      light.addColorStop(0, "transparent");
      light.addColorStop(0.75, color);
      light.addColorStop(1, "transparent");
      pen.globalAlpha = (isDark ? 0.13 : 0.18) * (0.65 + 0.35 * Math.sin(part * 40 + index * 9));
      pen.fillStyle = light;
      pen.fillRect(x, y - tall / 2, STRIP, tall);
    }
  }
  pen.globalAlpha = 1;
}
