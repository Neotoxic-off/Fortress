import { describe, expect, it } from "vitest";
import { binaryString, decodeHeader, parseMail, type Mail } from "./mail.js";

function mailOf(lines: readonly string[]): Mail {
  return parseMail(binaryString(new TextEncoder().encode(lines.join("\r\n"))));
}

describe("decodeHeader", () => {
  it.each([
    ["=?utf-8?Q?R=C3=A9union_du?= =?utf-8?B?IGx1bmRp?=", "Réunion du lundi"],
    ["=?iso-8859-1?q?=E9t=E9?=", "été"],
    ["=?no-such-set?q?a?=", "a"],
    ["plain", "plain"],
  ])("reads %j", (value: string, expected: string) => {
    expect(decodeHeader(value)).toBe(expected);
  });
});

describe("parseMail", () => {
  it("reads the headers, the text and the attachments", () => {
    const mail: Mail = mailOf([
      "From: Ann <ann@example.com>",
      "To: bob@example.com,",
      " cy@example.com",
      "Subject: Lease",
      'Content-Type: multipart/mixed; boundary="xx"',
      "",
      "--xx",
      "Content-Type: text/plain; charset=utf-8",
      "Content-Transfer-Encoding: quoted-printable",
      "",
      "Caf=C3=A9 =",
      "noir",
      "--xx",
      "Content-Type: application/pdf",
      'Content-Disposition: attachment; filename="lease.pdf"',
      "Content-Transfer-Encoding: base64",
      "",
      "aGVsbG8=",
      "--xx--",
    ]);
    expect(mail).toEqual({
      subject: "Lease",
      from: "Ann <ann@example.com>",
      to: "bob@example.com, cy@example.com",
      date: "",
      text: [{ kind: "paragraph", text: "Café noir" }],
      attachments: [{ name: "lease.pdf", size: 5 }],
    });
  });

  it("reads a web page as text, without its scripts", () => {
    const mail: Mail = mailOf([
      "Content-Type: text/html",
      "",
      "<script>x()</script><p>Hi<img src=http://tracker.example></p>",
    ]);
    expect(mail.text).toEqual([{ kind: "paragraph", text: "Hi" }]);
  });

  it.each(["", "\n\n", "Content-Type: multipart/mixed; boundary=a\n\n--a\n--a", "x"])(
    "reads %j without failing",
    (source: string) => {
      expect(() => parseMail(source)).not.toThrow();
    },
  );
});
