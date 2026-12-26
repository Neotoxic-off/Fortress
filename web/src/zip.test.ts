import { describe, expect, it } from "vitest";
import { sourceFrom, zipOf } from "./archive.fixture.js";
import { listEntries, readEntry, type ByteSource, type ZipEntry, type ZipListing } from "./zip.js";

async function firstEntry(source: ByteSource): Promise<ZipEntry> {
  const [entry]: ZipEntry[] = (await listEntries(source)).entries;
  if (entry === undefined) throw new Error("The archive is empty.");
  return entry;
}

describe("listEntries", () => {
  it("lists the files with their unpacked size", async () => {
    const { entries, isComplete }: ZipListing = await listEntries(
      sourceFrom(await zipOf({ "a.txt": "hello", b: "" })),
    );
    expect(entries.map(({ name, size }: ZipEntry) => [name, size])).toEqual([
      ["a.txt", 5],
      ["b", 0],
    ]);
    expect(isComplete).toBe(true);
  });

  it("refuses a file that is not an archive", async () => {
    await expect(listEntries(sourceFrom(new Uint8Array(100)))).rejects.toThrow("not an archive");
  });

  it("refuses a list that would start past the end of the file", async () => {
    const bytes: Uint8Array<ArrayBuffer> = await zipOf({ a: "x" });
    new DataView(bytes.buffer).setUint32(bytes.length - 6, 0xffff_ffff, true);
    await expect(listEntries(sourceFrom(bytes))).rejects.toThrow("not an archive");
  });
});

describe("listEntries of a damaged archive", () => {
  it("lists what it can and says the list is not complete", async () => {
    const bytes: Uint8Array<ArrayBuffer> = await zipOf({ a: "x", b: "y" });
    // The second entry of the list, 47 bytes each, loses its signature.
    bytes[bytes.length - 22 - 47] = 0;
    const { entries, isComplete }: ZipListing = await listEntries(sourceFrom(bytes));
    expect([entries.length, isComplete]).toEqual([1, false]);
  });
});

describe("readEntry", () => {
  it("unpacks one file", async () => {
    const source: ByteSource = sourceFrom(await zipOf({ skipped: "no", "a.txt": "hello" }));
    const entry: ZipEntry | undefined = (await listEntries(source)).entries[1];
    if (entry === undefined) throw new Error("The second file is missing.");
    expect(new TextDecoder().decode(await readEntry(source, entry))).toBe("hello");
  });

  it("stops unpacking past the limit, whatever size the archive claims", async () => {
    const source: ByteSource = sourceFrom(await zipOf({ bomb: "0".repeat(5_000_000) }));
    const entry: ZipEntry = { ...(await firstEntry(source)), size: 1 };
    await expect(readEntry(source, entry, 100_000)).rejects.toThrow("too large");
  });

  it("refuses a file with a password of its own", async () => {
    const source: ByteSource = sourceFrom(await zipOf({ a: "x" }));
    const entry: ZipEntry = { ...(await firstEntry(source)), isEncrypted: true };
    await expect(readEntry(source, entry)).rejects.toThrow("password");
  });

  it("lists a file packed in a way it cannot read, and refuses to unpack it", async () => {
    const source: ByteSource = sourceFrom(await zipOf({ a: "x" }));
    const entry: ZipEntry = { ...(await firstEntry(source)), method: 14 };
    await expect(readEntry(source, entry)).rejects.toThrow("cannot read");
  });
});
