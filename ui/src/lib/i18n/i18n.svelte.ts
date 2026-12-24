// The language of the interface. Every text a user sees comes from a catalogue:
//
//   t('list.selectAll')                       en.json: "Select all"
//   t('list.moved', { place })                "Moved to {place}"
//   t('list.selected', { count })             { "one": "{count} conversation", "other": "{count} conversations" }
//   <T k="setup.browser" {values}>            markup or a link inside of a sentence, see T.svelte
//
// Numbers among the values are written as the language does it; whatever is no amount (a port, a year) is passed as a
// string. English is always there, and stands in for what a language does not have. See docs/TRANSLATING.md.
import en from './en.json';
import { available, best, english, regional, rightToLeft } from './languages';

export type Key = keyof typeof en;
export type Value = string | number | null | undefined;
export type Values = Record<string, Value>;
/** By the names of Intl.PluralRules, and `=1` for exactly this number. */
type Forms = { other: string; [form: string]: string | undefined };
type Texts = Record<string, string | Forms>;

const files = import.meta.glob<Texts>(['./*.json', '!./en.json', '!./en.notes.json'], { import: 'default' });
const engineFiles = import.meta.glob<Record<string, string>>(['./engine/*.json', '!./engine/en.json'], { import: 'default' });
/** What can be chosen, without English. `qps` is made out of English, to find texts that are missing here. */
export const languages: readonly string[] = available(Object.keys(files));
const PSEUDO = ['qps', 'qps-rtl'];

const REMEMBERED = 'postrider.language';
const remembered = (): string => { try { return localStorage.getItem(REMEMBERED) ?? ''; } catch { return ''; } };
const wished = (): readonly string[] => (typeof navigator === 'undefined' ? ['en'] : navigator.languages);
const wants = (chosen: string): string => (languages.includes(chosen) || chosen === english || PSEUDO.includes(chosen) ? chosen : best(wished(), languages));

/** Who gets English only because there is nothing better still knows dates the way the system writes them. */
const localeOf = (tag: string): string =>
  tag === english && !remembered() ? (wished()[0] ?? english) : regional(PSEUDO.includes(tag) ? english : tag, wished());

class Language {
  /** What the interface speaks now. */
  tag = $state(english);
  /** For Intl: the same language as it is written where the user lives. */
  locale = $state(localeOf(english));
  texts = $state.raw<Texts>(en as Texts);
  engine = $state.raw<Record<string, string>>({});
  #turn = 0;

  /** Before anything is drawn, with what was chosen the last time: the settings can still be locked. Nothing to wait for in English. */
  start(): Promise<void> | null {
    const tag = wants(remembered());
    return tag === this.tag ? null : this.#show(tag);
  }
  /** Whether it is written from right to left. */
  get rtl(): boolean { return rightToLeft(this.tag); }
  /** What the system asks for, of what there is. */
  get ofSystem(): string { return best(wished(), languages); }
  /** `''`: that of the system. */
  use(chosen: string): Promise<void> {
    try { if (chosen !== remembered()) localStorage.setItem(REMEMBERED, chosen); } catch { /* then only for now */ }
    return this.#show(wants(chosen));
  }
  async #show(tag: string): Promise<void> {
    const turn = ++this.#turn;
    if (tag === this.tag) return void (this.locale = localeOf(tag));
    const [texts, engine] = await this.#load(tag).catch(() => [null, {}] as const);
    // Another one was chosen meanwhile, or the file is missing.
    if (turn !== this.#turn || !texts) return;
    this.texts = texts;
    this.engine = engine;
    this.locale = localeOf(tag);
    this.tag = tag;
    const root = document.documentElement;
    root.lang = tag === english || PSEUDO.includes(tag) ? english : this.locale;
    root.dir = rightToLeft(tag) ? 'rtl' : 'ltr';
  }
  async #load(tag: string): Promise<readonly [Texts, Record<string, string>]> {
    if (tag === english) return [en as Texts, {}];
    if (__DEMO__ && PSEUDO.includes(tag)) {
      const [{ lengthen, pseudo }, { default: said }] = await Promise.all([import('./pseudo'), import('./engine/en.json')]);
      return [pseudo(en as Texts), Object.fromEntries(Object.entries(said as Record<string, string>).map(([key, text]) => [key, lengthen(text)]))];
    }
    const engine = engineFiles[`./engine/${tag}.json`];
    return Promise.all([files[`./${tag}.json`]!(), engine ? engine() : {}]);
  }
}
export const language = new Language();

/** The arrow key that leads the same way in a row of things as this one does from left to right. */
export const along = (key: string): string => (!language.rtl ? key : key === 'ArrowLeft' ? 'ArrowRight' : key === 'ArrowRight' ? 'ArrowLeft' : key);

let rules: { locale: string; tag: string; plural: Intl.PluralRules; number: Intl.NumberFormat } | null = null;
const intl = () => {
  const { locale, tag } = language;
  if (rules?.locale !== locale || rules.tag !== tag) rules = { locale, tag, plural: new Intl.PluralRules(PSEUDO.includes(tag) ? english : tag), number: new Intl.NumberFormat(locale) };
  return rules;
};
export const number = (n: number): string => intl().number.format(n);

/** The text as it is in the catalogue, in the form that goes with `count`. */
export function pattern(key: Key, count?: Value): string {
  const text = language.texts[key] ?? (en as Texts)[key];
  if (text === undefined) return key;
  if (typeof text === 'string') return text;
  const n = typeof count === 'number' ? count : 0;
  return text[`=${n}`] ?? text[intl().plural.select(n)] ?? text.other;
}
export const fill = (text: string, values: Values): string =>
  text.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const v = values[name];
    return v === undefined ? whole : typeof v === 'number' ? number(v) : (v ?? '');
  });

/** A text of the interface in the language of the user. In markup and in `$derived` it changes with the language. */
export function t(key: Key, values?: Values): string {
  const text = pattern(key, values?.count);
  return values ? fill(text, values) : text;
}
/** An address as part of a line that goes from right to left: without this, its last bracket would jump to the other end. */
export const apart = (text: string): string => (language.rtl ? `\u2066${text}\u2069` : text);
