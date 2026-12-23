/** The rule of core/src/password.rs, shown as a hint before the server decides. */
export const PATTERN_HINT: string =
  "Not just one character repeated or a straight run like abcd or 1234.";

/** One character repeated (step 0) or a run going up or down by one (step ±1), any case. */
export function isStraightRun(password: string): boolean {
  const codes: number[] = Array.from(
    password,
    (character: string) => asciiLower(character).codePointAt(0) ?? 0,
  );
  const steps: number[] = codes
    .slice(1)
    .map((code: number, index: number) => code - (codes[index] ?? 0));
  const [first]: number[] = steps;
  if (first === undefined) return true;
  return Math.abs(first) <= 1 && steps.every((step: number) => step === first);
}

/** Lowercases A-Z only, as Rust's `to_ascii_lowercase` does. */
function asciiLower(character: string): string {
  return /^[A-Z]$/.test(character) ? character.toLowerCase() : character;
}
