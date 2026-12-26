/** The artwork of the backgrounds, from web/art. */

const loaded: Map<string, Promise<HTMLImageElement | null>> = new Map<
  string,
  Promise<HTMLImageElement | null>
>();

function load(name: string): Promise<HTMLImageElement | null> {
  return new Promise((resolve: (image: HTMLImageElement | null) => void) => {
    const image: HTMLImageElement = new Image();
    image.addEventListener("load", () => {
      resolve(image);
    });
    image.addEventListener("error", () => {
      resolve(null);
    });
    image.src = `/art/${name}`;
  });
}

/** The picture of this name, loaded once; null when there is none. */
export function artwork(name: string): Promise<HTMLImageElement | null> {
  const known: Promise<HTMLImageElement | null> = loaded.get(name) ?? load(name);
  loaded.set(name, known);
  return known;
}

/** The pictures of `names` that exist, by name. */
export async function artworks(
  names: readonly string[],
): Promise<ReadonlyMap<string, HTMLImageElement>> {
  const found: Map<string, HTMLImageElement> = new Map<string, HTMLImageElement>();
  await Promise.all(
    names.map(async (name: string): Promise<void> => {
      const image: HTMLImageElement | null = await artwork(name);
      if (image !== null) found.set(name, image);
    }),
  );
  return found;
}
