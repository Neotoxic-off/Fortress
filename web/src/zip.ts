/**
 * Reads a ZIP archive piece by piece: only its list and the entries asked for are fetched, so a
 * large archive opens as fast as a small one. Sizes an archive claims are never believed.
 */

/** A file read by ranges, `end` excluded. */
export interface ByteSource {
  readonly size: number;
  read(start: number, end: number): Promise<Uint8Array<ArrayBuffer>>;
}

export interface ZipEntry {
  readonly name: string;
  /** Bytes once unpacked, as the archive says. */
  readonly size: number;
  readonly packedSize: number;
  readonly isEncrypted: boolean;
  /** How it is packed: 0 for not at all, 8 for deflate, others Fortress cannot unpack. */
  readonly method: number;
  /** Where its own header starts in the archive. */
  readonly offset: number;
}

export interface ZipListing {
  readonly entries: ZipEntry[];
  /** False when the list is damaged or too long to be read whole. */
  readonly isComplete: boolean;
}

const END_SIGNATURE: number = 0x06054b50;
const ENTRY_SIGNATURE: number = 0x02014b50;
const LOCAL_SIGNATURE: number = 0x04034b50;
const END_BYTES: number = 22;
const ENTRY_BYTES: number = 46;
const LOCAL_BYTES: number = 30;
/** The comment that may follow the end record. */
const MOST_COMMENT_BYTES: number = 65_535;
const MOST_LIST_BYTES: number = 8 * 1024 * 1024;
const MOST_ENTRIES: number = 20_000;
/** A small file can unpack to a huge one. */
export const MOST_UNPACKED_BYTES: number = 16 * 1024 * 1024;
const METHOD_STORED: number = 0;
const METHOD_DEFLATED: number = 8;
const ENCRYPTED_FLAG: number = 1;

const NOT_AN_ARCHIVE: string = "This is not an archive Fortress can read.";
const TOO_LARGE: string = "This file is too large to preview.";

function viewOf(bytes: Uint8Array<ArrayBuffer>): DataView<ArrayBuffer> {
  return new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

/** Where the end record starts in `tail`, searched from the end: a comment may follow it. */
function endRecord(tail: DataView<ArrayBuffer>): number {
  for (let at: number = tail.byteLength - END_BYTES; at >= 0; at -= 1) {
    if (tail.getUint32(at, true) === END_SIGNATURE) return at;
  }
  throw new Error(NOT_AN_ARCHIVE);
}

function parseEntries(bytes: Uint8Array<ArrayBuffer>): ZipListing {
  const view: DataView<ArrayBuffer> = viewOf(bytes);
  const entries: ZipEntry[] = [];
  let at: number = 0;
  while (at + ENTRY_BYTES <= bytes.length && entries.length < MOST_ENTRIES) {
    if (view.getUint32(at, true) !== ENTRY_SIGNATURE) break;
    const nameEnd: number = at + ENTRY_BYTES + view.getUint16(at + 28, true);
    entries.push({
      name: new TextDecoder().decode(bytes.subarray(at + ENTRY_BYTES, nameEnd)),
      size: view.getUint32(at + 24, true),
      packedSize: view.getUint32(at + 20, true),
      isEncrypted: (view.getUint16(at + 8, true) & ENCRYPTED_FLAG) !== 0,
      method: view.getUint16(at + 10, true),
      offset: view.getUint32(at + 42, true),
    });
    at = nameEnd + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
  }
  return { entries, isComplete: at === bytes.length };
}

export async function listEntries(source: ByteSource): Promise<ZipListing> {
  const tailStart: number = Math.max(0, source.size - END_BYTES - MOST_COMMENT_BYTES);
  const tail: DataView<ArrayBuffer> = viewOf(await source.read(tailStart, source.size));
  const end: number = endRecord(tail);
  const length: number = tail.getUint32(end + 12, true);
  const start: number = tail.getUint32(end + 16, true);
  if (length > MOST_LIST_BYTES) throw new Error(TOO_LARGE);
  if (start + length > source.size) throw new Error(NOT_AN_ARCHIVE);
  if (length === 0) return { entries: [], isComplete: true };
  return parseEntries(await source.read(start, start + length));
}

/** The bytes `packed` unpacks to; fails past `most` of them instead of filling the memory. */
async function inflate(
  packed: Uint8Array<ArrayBuffer>,
  most: number,
): Promise<Uint8Array<ArrayBuffer>> {
  const unpacked: ReadableStream<Uint8Array<ArrayBuffer>> = new Blob([packed])
    .stream()
    .pipeThrough(new DecompressionStream("deflate-raw"));
  const reader: ReadableStreamDefaultReader<Uint8Array<ArrayBuffer>> = unpacked.getReader();
  const pieces: Uint8Array<ArrayBuffer>[] = [];
  let length: number = 0;
  for (;;) {
    const { done, value }: ReadableStreamReadResult<Uint8Array<ArrayBuffer>> = await reader.read();
    if (done) break;
    length += value.length;
    if (length > most) {
      await reader.cancel();
      throw new Error(TOO_LARGE);
    }
    pieces.push(value);
  }
  return new Uint8Array(await new Blob(pieces).arrayBuffer());
}

export async function readEntry(
  source: ByteSource,
  entry: ZipEntry,
  most: number = MOST_UNPACKED_BYTES,
): Promise<Uint8Array<ArrayBuffer>> {
  if (entry.isEncrypted) throw new Error("This file is protected by its own password.");
  if (entry.method !== METHOD_STORED && entry.method !== METHOD_DEFLATED) {
    throw new Error("This file is packed in a way Fortress cannot read.");
  }
  if (entry.packedSize > most) throw new Error(TOO_LARGE);
  const headerEnd: number = entry.offset + LOCAL_BYTES;
  if (headerEnd > source.size) throw new Error(NOT_AN_ARCHIVE);
  const header: DataView<ArrayBuffer> = viewOf(await source.read(entry.offset, headerEnd));
  if (header.getUint32(0, true) !== LOCAL_SIGNATURE) throw new Error(NOT_AN_ARCHIVE);
  const start: number = headerEnd + header.getUint16(26, true) + header.getUint16(28, true);
  const end: number = start + entry.packedSize;
  if (end > source.size) throw new Error(NOT_AN_ARCHIVE);
  if (entry.packedSize === 0) return new Uint8Array();
  const packed: Uint8Array<ArrayBuffer> = await source.read(start, end);
  return entry.method === METHOD_DEFLATED ? inflate(packed, most) : packed;
}
