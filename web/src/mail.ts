/** Saved e-mails (.eml): who, when, the text and the names of the attachments. */

import { Budget, readBlocks, type Block } from "./blocks.js";
import { WEB_PAGE } from "./office.js";
import { xmlTokens } from "./xml.js";

export interface Attachment {
  readonly name: string;
  readonly size: number;
}

export interface Mail {
  readonly subject: string;
  readonly from: string;
  readonly to: string;
  readonly date: string;
  readonly text: readonly Block[];
  readonly attachments: readonly Attachment[];
}

type Headers = ReadonlyMap<string, string>;

interface Part {
  readonly headers: Headers;
  /** One character a byte. */
  readonly body: string;
}

const MOST_DEPTH: number = 8;
const MOST_PARTS: number = 100;
const PIECE: number = 8192;
const BLANK_LINE: RegExp = /\r?\n\r?\n/u;
const FOLDED: RegExp = /\r?\n[ \t]+/gu;
const ENCODED_WORD: RegExp = /=\?([\w-]+)(?:\*[\w-]*)?\?([bq])\?([^?]*)\?=/giu;
const BETWEEN_WORDS: RegExp = /(\?=)\s+(?==\?)/gu;
const ESCAPED_BYTE: RegExp = /=([\da-f]{2})/giu;

/** `bytes` as a string of one character a byte, which keeps them whatever their encoding. */
export function binaryString(bytes: Uint8Array): string {
  const pieces: string[] = [];
  for (let start: number = 0; start < bytes.length; start += PIECE) {
    pieces.push(String.fromCharCode(...bytes.subarray(start, start + PIECE)));
  }
  return pieces.join("");
}

function decodeBytes(binary: string, charset: string): string {
  const bytes: Uint8Array = Uint8Array.from(binary, (at: string) => at.charCodeAt(0));
  try {
    return new TextDecoder(charset).decode(bytes);
  } catch {
    // An encoding the browser does not know.
    return new TextDecoder().decode(bytes);
  }
}

function fromBase64(text: string): string {
  const digits: string = text.replace(/[^A-Za-z0-9+/]/gu, "");
  // A last digit alone holds no whole byte, and atob would refuse everything for it.
  return atob(digits.length % 4 === 1 ? digits.slice(0, -1) : digits);
}

function fromQuotedPrintable(text: string): string {
  return text
    .replace(/=\r?\n/gu, "")
    .replace(ESCAPED_BYTE, (_: string, hex: string) => String.fromCharCode(parseInt(hex, 16)));
}

/** "=?utf-8?Q?R=C3=A9union?=" as "Réunion". */
export function decodeHeader(value: string): string {
  return value
    .replace(BETWEEN_WORDS, "$1")
    .replace(ENCODED_WORD, (_: string, charset: string, encoding: string, text: string) =>
      decodeBytes(
        encoding.toLowerCase() === "b"
          ? fromBase64(text)
          : fromQuotedPrintable(text.replaceAll("_", " ")),
        charset,
      ),
    );
}

function parsePart(source: string): Part {
  const blank: RegExpExecArray | null = BLANK_LINE.exec(source);
  const end: number = blank?.index ?? source.length;
  const headers: Map<string, string> = new Map<string, string>();
  for (const line of source.slice(0, end).replace(FOLDED, " ").split(/\r?\n/u)) {
    const colon: number = line.indexOf(":");
    const name: string = line.slice(0, Math.max(colon, 0)).toLowerCase();
    if (name !== "" && !headers.has(name)) headers.set(name, line.slice(colon + 1).trim());
  }
  return { headers, body: source.slice(end + (blank?.[0].length ?? 0)) };
}

/** The value of `name` in a header such as `text/plain; charset="utf-8"`. */
function parameter(header: string, name: string): string {
  for (const part of header.split(";").slice(1)) {
    const equals: number = part.indexOf("=");
    if (part.slice(0, Math.max(equals, 0)).trim().toLowerCase() !== name) continue;
    return part
      .slice(equals + 1)
      .trim()
      .replace(/^"|"$/gu, "");
  }
  return "";
}

/** The parts between the lines "--boundary". */
function innerParts(body: string, boundary: string): Part[] {
  return `\n${body}`
    .split(`\n--${boundary}`)
    .slice(1, MOST_PARTS + 1)
    .filter((part: string) => !part.startsWith("--"))
    .map((part: string) => parsePart(part.replace(/^[^\n]*\n/u, "")));
}

/** Every part that holds something, those inside others included. */
function leaves(part: Part, depth: number): Part[] {
  const type: string = part.headers.get("content-type") ?? "";
  const boundary: string = parameter(type, "boundary");
  if (!type.toLowerCase().startsWith("multipart/") || boundary === "" || depth >= MOST_DEPTH) {
    return [part];
  }
  return innerParts(part.body, boundary)
    .flatMap((inner: Part) => leaves(inner, depth + 1))
    .slice(0, MOST_PARTS);
}

function content(part: Part): string {
  const encoding: string = (part.headers.get("content-transfer-encoding") ?? "").toLowerCase();
  if (encoding === "base64") return fromBase64(part.body);
  return encoding === "quoted-printable" ? fromQuotedPrintable(part.body) : part.body;
}

function mediaType(part: Part): string {
  const [type = ""]: string[] = (part.headers.get("content-type") ?? "text/plain").split(";", 1);
  return type.trim().toLowerCase();
}

function attachmentName(part: Part): string {
  const disposition: string = part.headers.get("content-disposition") ?? "";
  const name: string =
    parameter(disposition, "filename") || parameter(part.headers.get("content-type") ?? "", "name");
  if (name === "" && !disposition.toLowerCase().startsWith("attachment")) return "";
  return decodeHeader(name) || "Unnamed";
}

/** The plain text of the message, else its web page read as text: nothing in it runs or loads. */
function textOf(parts: readonly Part[], budget: Budget): Block[] {
  const plain: Part | undefined = parts.find((part: Part) => mediaType(part) === "text/plain");
  const shown: Part | undefined =
    plain ?? parts.find((part: Part) => mediaType(part) === "text/html");
  if (shown === undefined) return [];
  const charset: string = parameter(shown.headers.get("content-type") ?? "", "charset") || "utf-8";
  const text: string = decodeBytes(content(shown), charset);
  if (plain === undefined) return readBlocks(xmlTokens(text), WEB_PAGE, budget);
  const shownText: string = budget.take(text.trim());
  return shownText === "" ? [] : [{ kind: "paragraph", text: shownText }];
}

export function parseMail(source: string, budget: Budget = new Budget()): Mail {
  const whole: Part = parsePart(source);
  const parts: Part[] = leaves(whole, 0);
  const header = (name: string): string => decodeHeader(whole.headers.get(name) ?? "");
  const attached: Part[] = parts.filter((part: Part) => attachmentName(part) !== "");
  return {
    subject: header("subject"),
    from: header("from"),
    to: header("to"),
    date: header("date"),
    text: textOf(
      parts.filter((part: Part) => attachmentName(part) === ""),
      budget,
    ),
    attachments: attached.map((part: Part): Attachment => ({
      name: attachmentName(part),
      size: content(part).length,
    })),
  };
}
