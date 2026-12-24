// Registering Postrider with a provider that lets only programs it knows use its sign-in page: what to choose
// there, and what can be right as an answer. The address of the provider's own guide comes from the engine.
import { t } from '$lib/i18n/i18n.svelte';
import type { OAuthClient, OAuthProvider } from '$lib/ipc/client';
import { providerName, sameProvider } from './provider';
import { checkIssuer } from './servers';

export interface Guide {
  steps: readonly string[];
  /** Something that surprises. */
  note: string | null;
  /** What the provider calls the id. */
  idName: string;
  secret: 'needed' | 'optional' | 'none';
}

/** `returnsTo`: the address that has to be entered there, if any. */
export function guideTo(provider: OAuthProvider, returnsTo: string | null): Guide {
  switch (provider.type) {
    case 'google': return {
      steps: [
        t('connection.signInToTheGoogleCloud'),
        t('connection.choosePersonalWhenYouAreAsked'),
        t('connection.underClientsCreateOneOfThe'),
        t('connection.copyItsClientIdAndClient'),
      ],
      note: t('connection.forSeveralGoogleAccountsChooseExternal'),
      idName: t('connection.clientId'), secret: 'needed',
    };
    case 'microsoft': return {
      steps: [
        t('connection.openAppRegistrationsInTheMicrosoft'),
        t('connection.allowAccountsInAnyOrganizational'),
        returnsTo ? t('connection.asRedirectUriChoosePublicClient', { address: returnsTo }) : t('connection.asRedirectUriChoosePublicClient2'),
        t('connection.copyTheApplicationClientIdInto'),
      ],
      note: t('connection.microsoftRegistersProgramsOnlyIn'),
      idName: t('connection.applicationClientId'), secret: 'none',
    };
    default: return {
      // As the engine does it: a port of this computer, a new one each time (RFC 8252).
      steps: [provider.type === 'custom' && !provider.issuer
        ? t('connection.askWhoeverRunsTheSignIn', { address: returnsTo ?? 'http://127.0.0.1/' })
        : t('connection.askWhoeverRunsNameForA', { name: providerName(provider), address: returnsTo ?? 'http://127.0.0.1/' })],
      note: null, idName: t('connection.clientId'), secret: 'optional',
    };
  }
}

/** Why the page about it comes up. `has`: there is a registration already. */
export function introduce(provider: OAuthProvider, has: boolean): { title: string; lead: string } {
  const name = providerName(provider);
  return has ? { title: t('connection.yourRegistrationWithName', { name }), lead: t('connection.ifNameShowsAnErrorThat', { name }) }
    : { title: t('connection.nameDoesNotKnowThisBuild', { name }), lead: t('connection.nameOffersItsSignInPage', { name }) };
}

/** What is typed. The address counts only where the service itself is a part of it. */
export interface ClientEntry { issuer: string; id: string; secret: string }
export type ClientErrors = Partial<Record<keyof ClientEntry, string>>;

export const entryOf = (c: OAuthClient | null): ClientEntry => ({ issuer: c?.provider.type === 'custom' ? c.provider.issuer : '', id: c?.client_id ?? '', secret: c?.client_secret ?? '' });

/** Why something cannot be an id from there. */
function objection(provider: OAuthProvider, id: string): string | null {
  if (/\s/.test(id)) return t('connection.thereCannotBeASpaceIn');
  if (provider.type === 'google' && !id.endsWith('.apps.googleusercontent.com')) return t('connection.anIdFromGoogleEndsWith');
  if (provider.type === 'microsoft' && !/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id)) return t('connection.anIdFromMicrosoftLooksLike');
  return null;
}
/** `any`: which service it is, is entered as well. */
export function checkClient(provider: OAuthProvider, e: ClientEntry, any = false): ClientErrors {
  const { secret } = guideTo(provider, null);
  const id = e.id.trim();
  const wrong: Record<keyof ClientEntry, string | null> = {
    issuer: any ? checkIssuer(e.issuer) : null,
    id: id === '' ? (provider.type === 'microsoft' ? t('connection.enterTheApplicationClientId') : t('connection.enterTheClientId')) : objection(provider, id),
    secret: secret === 'needed' && e.secret.trim() === '' ? t('connection.enterTheClientSecret') : null,
  };
  return Object.fromEntries(Object.entries(wrong).filter(([, text]) => text !== null));
}
export function toClient(provider: OAuthProvider, e: ClientEntry, any = false): OAuthClient {
  const { secret } = guideTo(provider, null);
  return { provider: any ? { type: 'custom', issuer: e.issuer.trim() } : provider, client_id: e.id.trim(), client_secret: secret === 'none' ? null : e.secret.trim() || null };
}

/** `old` is what is replaced, or `null` for a new one; `next` is `null` to remove it. */
export function put(all: readonly OAuthClient[], old: OAuthClient | null, next: OAuthClient | null): OAuthClient[] {
  const rest = all.filter((c) => !(old && sameProvider(c.provider, old.provider)) && !(next && sameProvider(c.provider, next.provider)));
  return next ? [...rest, next] : rest;
}
