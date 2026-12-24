// What `scripts/notices.ts` collects about the work of others in this product.
import { sentences } from '$lib/util/format';
import { t } from '$lib/i18n/i18n.svelte';
export interface Part {
  name: string;
  version: string;
  /** As its authors declare it, such as `MIT OR Apache-2.0`. */
  licence: string;
  /** Where exactly this version can be had. */
  source: string;
  /** Places in `Notices.texts`; read one after the other they are its licence. */
  texts: number[];
  /** Only for a package that comes without a text. */
  authors?: string;
}
export interface Notices {
  /** `false` only while developing without the Rust tools. */
  complete: boolean;
  packages: Part[];
  texts: string[];
}

export const textOf = (all: Notices, p: Part): string =>
  p.texts.length ? p.texts.map((i) => all.texts[i] ?? '').join('\n\n') : sentences(t('about.thisPackageComesWithoutTheText'), p.authors && t('about.itIsByAuthors', { authors: p.authors }));

/** By name or licence. */
export function search(all: Notices, typed: string): Part[] {
  const words = typed.trim().toLowerCase().split(/\s+/);
  return all.packages.filter((p) => words.every((w) => `${p.name} ${p.licence}`.toLowerCase().includes(w)));
}
