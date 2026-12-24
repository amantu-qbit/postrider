// Work that takes long and stands still for a while.
import { t } from '$lib/i18n/i18n.svelte';
import type { Waits } from '$lib/ipc/client';
import { fmt, sentences } from './format';
import { sentence } from './signin';

/** Why nothing moves, for somebody who wonders whether it hangs. It is never a matter of days. */
export function standstill({ why, until }: Waits): string {
  return sentences(sentence(why.message), until === null ? t('sync.itGoesOnByItself') : t('sync.itGoesOnAtTime', { time: fmt({ hour: 'numeric', minute: '2-digit' }).format(until * 1000) }));
}
