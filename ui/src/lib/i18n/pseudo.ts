// A language nobody speaks, made out of the English texts: longer by a third, with accents, between brackets. What stays
// plain in it is missing in the catalogue; what loses its last bracket is cut off. Only for development and tests.
const ACCENTS: Record<string, string> = Object.fromEntries([...'aåbƀcçdðeéfƒgĝhĥiîjĵkķlļmɱnñoöpþqɋrŕsštţuûvṽwŵxẋyýzžAÅBƁCÇDÐEÉFƑGĜHĤIÎJĴKĶLĻMṀNÑOÖPÞQɊRŔSŠTŢUÛVṼWŴXẊYÝZŽ'].reduce<[string, string][]>((all, c, i, s) => (i % 2 ? all : [...all, [c, s[i + 1]!]]), []));

/** Placeholders and tags stay as they are. */
export function lengthen(text: string): string {
  const letters = text.replace(/\{\w+\}|<\/?\w+>/g, '');
  const accented = text.replace(/\{\w+\}|<\/?\w+>|[a-z]/gi, (x) => ACCENTS[x] ?? x);
  return `[${accented}${' ~~~'.repeat(Math.ceil(letters.length / 12))}]`;
}
type Texts = Record<string, string | { other: string; [form: string]: string | undefined }>;
export const pseudo = (en: Texts): Texts =>
  Object.fromEntries(Object.entries(en).map(([key, text]) => [key, typeof text === 'string' ? lengthen(text) : Object.fromEntries(Object.entries(text).map(([form, s]) => [form, lengthen(s!)]))])) as Texts;
