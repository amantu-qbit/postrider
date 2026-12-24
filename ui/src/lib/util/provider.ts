// The services that let people sign in with their browser.
import { t } from '$lib/i18n/i18n.svelte';
import type { OAuthProvider } from '$lib/ipc/api.gen';

const NAMES = { google: 'Google', microsoft: 'Microsoft', yahoo: 'Yahoo', fastmail: 'Fastmail' } as const;

/**
 * What people call it. One that somebody entered has only its address, and all of it counts: one server can
 * hold several. What stands before an @ in it is left out, because it could pass for the host.
 */
export function providerName(p: OAuthProvider): string {
  if (p.type !== 'custom') return NAMES[p.type];
  try {
    const { host, pathname } = new URL(p.issuer);
    return host + pathname.replace(/\/+$/, '');
  } catch {
    return p.issuer.trim() || t('connection.theProvider');
  }
}
export const sameProvider = (a: OAuthProvider, b: OAuthProvider): boolean => a.type === b.type && (a.type !== 'custom' || b.type !== 'custom' || a.issuer === b.issuer);
