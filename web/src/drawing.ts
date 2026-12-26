/** How much an SVG drawing makes the browser draw, before it is given one that would freeze it. */

import { xmlTokens, type OpenTag } from "./xml.js";

interface Shape {
  /** Itself and the elements inside it. */
  count: number;
  /** The ids it draws again, once for each `<use>` inside it. */
  readonly uses: string[];
}

const MOST_NESTED: number = 100;

function target(tag: OpenTag): string {
  const address: string = tag.attributes.get("href") ?? tag.attributes.get("xlink:href") ?? "";
  return address.startsWith("#") ? address.slice(1) : "";
}

/** The shapes with an id, and under "" the whole drawing. */
function readShapes(xml: string): Map<string, Shape> {
  const whole: Shape = { count: 0, uses: [] };
  const shapes: Map<string, Shape> = new Map([["", whole]]);
  /** The shapes the element being read is in, null for one without an id. */
  const open: (Shape | null)[] = [whole];
  const inside: Set<Shape> = new Set([whole]);
  for (const token of xmlTokens(xml)) {
    if (token.kind === "text") continue;
    if (token.kind === "close") {
      const closed: Shape | null | undefined = open.length > 1 ? open.pop() : null;
      if (closed) inside.delete(closed);
      continue;
    }
    const id: string = token.attributes.get("id") ?? "";
    const shape: Shape | null = id === "" || shapes.has(id) ? null : { count: 0, uses: [] };
    if (shape !== null) {
      shapes.set(id, shape);
      inside.add(shape);
    }
    open.push(shape);
    // Only a drawing made to freeze nests this many shapes with an id.
    if (inside.size > MOST_NESTED) return new Map([["", { count: Infinity, uses: [] }]]);
    for (const around of inside) {
      around.count += 1;
      if (token.name === "use") around.uses.push(target(token));
    }
  }
  return shapes;
}

/** The elements drawn once every `<use>` is followed; Infinity when they never end. */
export function drawnElements(xml: string): number {
  const shapes: Map<string, Shape> = readShapes(xml);
  const known: Map<string, number> = new Map<string, number>();
  const drawn = (id: string, depth: number): number => {
    const shape: Shape | undefined = shapes.get(id);
    if (shape === undefined) return 0;
    const counted: number | undefined = known.get(id);
    if (counted !== undefined) return counted;
    if (depth > MOST_NESTED) return Infinity;
    // Until it is counted, a shape that draws itself again never ends.
    known.set(id, Infinity);
    let total: number = shape.count;
    for (const used of shape.uses) total += used === "" ? 0 : drawn(used, depth + 1);
    known.set(id, total);
    return total;
  };
  return drawn("", 0);
}
