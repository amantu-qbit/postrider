import { t } from '$lib/i18n/i18n.svelte';
/** Why a passphrase will not do, or `null` if it will. Length matters more than odd characters. */
export function objection(p: string): string | null {
  if (Array.from(p).length < 10) return t('security.useAtLeast10CharactersFour');
  if (new Set(p).size < 5) return t('security.thisRepeatsTheSameFewCharacters');
  if (/^[\d\s.\-/]+$/.test(p) && p.length < 20) return t('security.datesAndNumbersAreQuickTo');
  return null;
}
