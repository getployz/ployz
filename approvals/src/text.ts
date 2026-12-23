/**
 * Text from anywhere but this page. All of it reaches the screen as text nodes; this file keeps it from hiding, moving
 * or padding what a person reads, and says when a letter only looks like the one it seems to be.
 */

const HIDDEN = /[^\P{C}\n\t\r]|[\p{Zl}\p{Zp}]|[^\P{Zs} ]/u;
const code = (character: string) => `U+${(character.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0")}`;

/** `text` with every character that would act rather than show written out, and each long gap counted. */
export function plain(text: string): string {
  return text
    .replace(new RegExp(HIDDEN, "gu"), (character) => `⟨${code(character)}⟩`)
    .replace(/ {4,}/gu, (run) => `⟨${run.length} spaces⟩`)
    .replace(/\n{3,}/gu, (run) => `⟨${run.length} new lines⟩`);
}

/** `text` with the characters the Engine escapes in every line, written as it writes them. */
export const asEngineEscapes = (text: string) =>
  text.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, (character) => `\\u{${(character.codePointAt(0) ?? 0).toString(16)}}`);

/** How the Engine writes a character that would act rather than show, less tabs and line ends. */
const ESCAPED = /\\u\{(?!9\}|a\}|d\})[0-9a-f]+\}/u;
/** Cyrillic and Greek letters drawn like a Latin one. A word of only these reads as another word. */
const TWINS = /^[аеорсухѕіјӏԁԛԝһгпАВЕКМНОРСТУХЅІЈΑΒΕΖΗΙΚΜΝΟΡΤΥΧαορνικυ]+$/u;
const ALPHABETS = [/\p{Script=Latin}/u, /\p{Script=Cyrillic}/u, /\p{Script=Greek}/u, /\p{Script=Armenian}/u, /\p{Script=Cherokee}/u];
const FOREIGN = /[^\x00-\x7f]/u;
/** Phonetic letters, such as ɑ and ɡ. No language's ordinary words hold one, and many are drawn like a plain letter. */
const PHONETIC = /[\u0250-\u02af\u1d00-\u1dbf\ua730-\ua731]/u;
const URL_LIKE = /:\/\//u;
/** A host's name inside a longer text: letters on both sides of a dot, one of them not plain. */
const HOST = /[\p{L}\p{M}\p{N}-]+(?:[.\u3002\uff0e\uff61][\p{L}\p{M}\p{N}-]+)+/gu;

const styled = (text: string) => text.normalize("NFKC") !== text.normalize("NFC");

function named(character: string): string {
  if (/\p{Script=Cyrillic}/u.test(character)) return "a Cyrillic letter";
  if (/\p{Script=Greek}/u.test(character)) return "a Greek letter";
  return HIDDEN.test(character) ? "a hidden character" : "not a plain letter";
}

function tell(piece: string, name: boolean): string {
  const foreign = [...piece].filter((character) => FOREIGN.test(character));
  const twin = foreign.find((character) => name || styled(character) || PHONETIC.test(character) || !/\p{Script=Latin}/u.test(character)) ?? foreign[0] ?? "";
  return `Look-alike letters. “${plain(twin)}” is ${named(twin)} (${code(twin)}).`;
}

/**
 * Why `text` may not be what it looks like, or null. A `name` (a variable, an image, an address, a path) holds only
 * plain letters, so any other counts. In ordinary text only a word that mixes alphabets, or is all twins, does.
 */
export function lookalike(text: string, name = false): string | null {
  if (ESCAPED.test(text)) return "Holds hidden characters, shown here as \\u{…}.";
  if (name || URL_LIKE.test(text)) return FOREIGN.test(text) ? tell(text, name) : null;
  return oddText(text);
}

/** Why ordinary `text`, as it's stored, may not be what it looks like, or null. */
export function oddText(text: string): string | null {
  const hidden = HIDDEN.exec(text);
  if (hidden !== null) return tell(hidden[0], true);
  const host = text.match(HOST)?.find((part) => FOREIGN.test(part) && /\.[a-z]{2,}$/iu.test(part));
  if (host !== undefined) return tell(host, true);
  const word = text.split(/[^\p{L}\p{M}\p{N}]+/u).find((part) => FOREIGN.test(part)
    && (styled(part) || TWINS.test(part) || PHONETIC.test(part) || ALPHABETS.filter((alphabet) => alphabet.test(part)).length > 1));
  return word === undefined ? null : tell(word, false);
}
