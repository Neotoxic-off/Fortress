/** Builds small ZIP archives for the tests. */

import type { ByteSource } from "./zip.js";

const encoder: TextEncoder = new TextEncoder();

function header(
  size: number,
  fields: readonly (readonly [number, number, 2 | 4])[],
): Uint8Array<ArrayBuffer> {
  const view: DataView<ArrayBuffer> = new DataView(new ArrayBuffer(size));
  for (const [at, value, bytes] of fields) {
    if (bytes === 2) view.setUint16(at, value, true);
    else view.setUint32(at, value, true);
  }
  return new Uint8Array(view.buffer);
}

async function joined(parts: readonly Uint8Array<ArrayBuffer>[]): Promise<Uint8Array<ArrayBuffer>> {
  return new Uint8Array(await new Blob([...parts]).arrayBuffer());
}

async function deflated(text: string): Promise<Uint8Array<ArrayBuffer>> {
  const packed: ReadableStream = new Blob([text])
    .stream()
    .pipeThrough(new CompressionStream("deflate-raw"));
  return new Uint8Array(await new Response(packed).arrayBuffer());
}

/** An archive of `files`, every one compressed. */
export async function zipOf(
  files: Readonly<Record<string, string>>,
): Promise<Uint8Array<ArrayBuffer>> {
  const bodies: Uint8Array<ArrayBuffer>[] = [];
  const list: Uint8Array<ArrayBuffer>[] = [];
  let offset: number = 0;
  for (const [name, text] of Object.entries(files)) {
    const nameBytes: Uint8Array<ArrayBuffer> = encoder.encode(name);
    const packed: Uint8Array<ArrayBuffer> = await deflated(text);
    const size: number = encoder.encode(text).length;
    const local: Uint8Array<ArrayBuffer> = header(30, [
      [0, 0x04034b50, 4],
      [8, 8, 2],
      [18, packed.length, 4],
      [22, size, 4],
      [26, nameBytes.length, 2],
    ]);
    const entry: Uint8Array<ArrayBuffer> = header(46, [
      [0, 0x02014b50, 4],
      [10, 8, 2],
      [20, packed.length, 4],
      [24, size, 4],
      [28, nameBytes.length, 2],
      [42, offset, 4],
    ]);
    bodies.push(local, nameBytes, packed);
    list.push(entry, nameBytes);
    offset += local.length + nameBytes.length + packed.length;
  }
  const listed: Uint8Array<ArrayBuffer> = await joined(list);
  const end: Uint8Array<ArrayBuffer> = header(22, [
    [0, 0x06054b50, 4],
    [12, listed.length, 4],
    [16, offset, 4],
  ]);
  return joined([...bodies, listed, end]);
}

export function sourceFrom(bytes: Uint8Array<ArrayBuffer>): ByteSource {
  return {
    size: bytes.length,
    read: (start: number, end: number) => Promise.resolve(bytes.slice(start, end)),
  };
}
