/**
 * The rule of core/src/password.rs, shown as a hint before the server decides. A password is too
 * easy to guess when it has fewer than MIN_DISTINCT different characters, is one chunk repeated,
 * or keeps fewer than MIN_UNPREDICTABLE characters once runs (abcd, 4321, aaaa, qwer), years and
 * common words (also as p@ssw0rd) are set aside.
 */
export const PATTERN_HINT: string =
  "Too easy to guess. Avoid repeats, runs like abcd, 1234 or qwerty, years and common words like password. A few unrelated words work well.";

const MIN_DISTINCT: number = 6;
const MIN_UNPREDICTABLE: number = 10;
const MIN_RUN: number = 4;
const KEYBOARD_ROWS: readonly string[] = [
  "1234567890",
  "qwertyuiop",
  "asdfghjkl",
  "zxcvbnm",
  "azertyuiop",
  "qsdfghjklm",
  "wxcvbn",
];
const COMMON_WORDS: readonly string[] = [
  "password",
  "motdepasse",
  "qwerty",
  "azerty",
  "letmein",
  "welcome",
  "admin",
  "iloveyou",
  "fortress",
  "monkey",
  "dragon",
  "sunshine",
  "princess",
  "football",
  "baseball",
  "master",
  "secret",
  "login",
  "hello",
  "summer",
];
/** Digits and symbols written for a letter, as in p@ssw0rd. */
const LOOKALIKES: ReadonlyMap<string, string> = new Map<string, string>([
  ["0", "o"],
  ["1", "i"],
  ["!", "i"],
  ["3", "e"],
  ["4", "a"],
  ["@", "a"],
  ["5", "s"],
  ["$", "s"],
  ["7", "t"],
]);

export function isPredictable(password: string): boolean {
  const characters: string[] = Array.from(password, asciiLower);
  return (
    new Set(characters).size < MIN_DISTINCT ||
    isRepeatedChunk(characters) ||
    unpredictableCount(characters) < MIN_UNPREDICTABLE
  );
}

/** One chunk written at least twice, the last copy maybe cut short (Knuth-Morris-Pratt). */
export function isRepeatedChunk(characters: readonly string[]): boolean {
  const count: number = characters.length;
  if (count < 2) return false;
  const borders: number[] = [0];
  for (let index: number = 1; index < count; index += 1) {
    let border: number = borders[index - 1] ?? 0;
    while (border > 0 && characters[index] !== characters[border]) {
      border = borders[border - 1] ?? 0;
    }
    if (characters[index] === characters[border]) border += 1;
    borders.push(border);
  }
  return 2 * (count - (borders[count - 1] ?? 0)) <= count;
}

function unpredictableCount(characters: readonly string[]): number {
  const predictable: boolean[] = characters.map(() => false);
  markRuns(
    characters.map((character: string) => character.codePointAt(0)),
    predictable,
  );
  for (const row of KEYBOARD_ROWS) markRuns(rowPositions(characters, row), predictable);
  markYears(characters, predictable);
  markCommonWords(characters, predictable);
  return predictable.filter((marked: boolean) => !marked).length;
}

function rowPositions(characters: readonly string[], row: string): (number | undefined)[] {
  return characters.map((character: string) => {
    const position: number = row.indexOf(character);
    return position === -1 ? undefined : position;
  });
}

/** Marks every stretch of MIN_RUN or more positions going down by one, staying, or going up. */
function markRuns(positions: readonly (number | undefined)[], predictable: boolean[]): void {
  for (const step of [-1, 0, 1]) {
    let start: number = 0;
    for (let index: number = 1; index <= positions.length; index += 1) {
      const previous: number | undefined = positions[index - 1];
      const next: number | undefined = positions[index];
      const continues: boolean =
        previous !== undefined && next !== undefined && next - previous === step;
      if (!continues) {
        if (index - start >= MIN_RUN) predictable.fill(true, start, index);
        start = index;
      }
    }
  }
}

/** Marks 1900 to 2099. */
function markYears(characters: readonly string[], predictable: boolean[]): void {
  for (let start: number = 0; start + 4 <= characters.length; start += 1) {
    if (/^(19|20)\d\d$/.test(characters.slice(start, start + 4).join(""))) {
      predictable.fill(true, start, start + 4);
    }
  }
}

function markCommonWords(characters: readonly string[], predictable: boolean[]): void {
  const letters: string[] = characters.map(
    (character: string) => LOOKALIKES.get(character) ?? character,
  );
  for (const word of COMMON_WORDS) {
    for (let start: number = 0; start + word.length <= letters.length; start += 1) {
      if (letters.slice(start, start + word.length).join("") === word) {
        predictable.fill(true, start, start + word.length);
      }
    }
  }
}

/** Lowercases A-Z only, as Rust's `to_ascii_lowercase` does. */
function asciiLower(character: string): string {
  return /^[A-Z]$/.test(character) ? character.toLowerCase() : character;
}
