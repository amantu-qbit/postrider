// Which language fits. Pure functions about language tags.
export const english = 'en';

/** The tags of the catalogues, from the names of their files. */
export const available = (paths: readonly string[]): string[] => paths.map((p) => p.replace(/^.*\/|\.json$/g, '')).sort();

const OTHER_NAMES: Record<string, string> = { no: 'nb', nn: 'nb', iw: 'he', in: 'id', tl: 'fil' };
interface Parts { language: string; script: string | undefined; region: string | undefined }
function parts(tag: string): Parts | null {
  try {
    const l = new Intl.Locale(tag).maximize();
    return { language: OTHER_NAMES[l.language] ?? l.language, script: l.script, region: l.region };
  } catch {
    return null;
  }
}
const alike = (a: Parts, b: Parts): boolean => a.language === b.language && a.script === b.script;

/** The first language the user wishes for that there is. Chinese is told apart by its script, Portuguese by its country if possible. */
export function best(wishes: readonly string[], tags: readonly string[]): string {
  for (const wish of wishes) {
    const w = parts(wish);
    if (!w) continue;
    if (w.language === english) return english;
    const fit = tags.filter((tag) => { const p = parts(tag); return p !== null && alike(p, w); });
    const found = fit.find((tag) => parts(tag)!.region === w.region) ?? fit[0];
    if (found) return found;
  }
  return english;
}
/**
 * `de` for somebody whose system speaks `de-AT` is `de-AT`: dates and numbers differ. English on a German system is
 * `en-DE`, which does not put the month first.
 */
export function regional(tag: string, wishes: readonly string[]): string {
  const p = parts(tag);
  const own = p && wishes.find((wish) => { const w = parts(wish); return w !== null && alike(p, w); });
  if (own) return own;
  const region = parts(wishes[0] ?? '')?.region;
  return region && !new Intl.Locale(tag).region ? `${tag}-${region}` : tag;
}

const RIGHT_TO_LEFT = new Set(['Arab', 'Hebr', 'Syrc', 'Thaa', 'Nkoo', 'Adlm']);
export const rightToLeft = (tag: string): boolean => tag === 'qps-rtl' || RIGHT_TO_LEFT.has(parts(tag)?.script ?? '');

/** `Deutsch`, `Português (Brasil)`, `日本語`: what a language calls itself. */
export function ownName(tag: string): string {
  const name = new Intl.DisplayNames([tag], { type: 'language' }).of(tag) ?? tag;
  return name.charAt(0).toLocaleUpperCase(tag) + name.slice(1);
}
