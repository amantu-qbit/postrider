// Registering Postrider with a provider that lets only programs it knows use its sign-in page: what to choose
// there, and what can be right as an answer. The address of the provider's own guide comes from the engine.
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
        'Sign in to the Google Cloud console with the account whose mail you want here, and create a project. Any name will do. Switch on the Gmail API for it.',
        'Choose “Personal” when you are asked who will use it. It then works for this one account, without a check by Google.',
        'Under “Clients”, create one of the type “Desktop app”.',
        'Copy its client ID and client secret into the fields below. Google shows the secret only once.',
      ],
      note: 'For several Google accounts choose “External” instead, and publish the project: as long as it is in testing, Google asks you to sign in again every seven days. When you sign in, Google warns about a program that it has not verified. That is your own.',
      idName: 'Client ID', secret: 'needed',
    };
    case 'microsoft': return {
      steps: [
        'Open “App registrations” in the Microsoft Entra admin center, and choose “New registration”. Any name will do.',
        'Allow accounts in any organizational directory and personal Microsoft accounts.',
        `As redirect URI choose “Public client/native (mobile & desktop)”${returnsTo ? ` and enter ${returnsTo}` : ''}`,
        'Copy the application (client) ID into the field below.',
      ],
      note: 'Microsoft registers programs only in a directory. One from work or school exists already, but its administrator may have to allow this. For a personal account you have to sign up for Azure first, which may ask for a payment card.',
      idName: 'Application (client) ID', secret: 'none',
    };
    default: return {
      // As the engine does it: a port of this computer, a new one each time (RFC 8252).
      steps: [`Ask whoever runs ${provider.type === 'custom' && !provider.issuer ? 'the sign-in service' : providerName(provider)} for a client ID for a desktop program that uses PKCE. It returns to ${returnsTo ?? 'http://127.0.0.1/'}, each time with another port.`],
      note: null, idName: 'Client ID', secret: 'optional',
    };
  }
}

/** Why the page about it comes up. `has`: there is a registration already. */
export function introduce(provider: OAuthProvider, has: boolean): { title: string; lead: string } {
  const name = providerName(provider);
  return has ? { title: `Your registration with ${name}`, lead: `If ${name} shows an error that speaks of the client, one of these is wrong or was deleted.` }
    : { title: `${name} does not know this build of Postrider`, lead: `${name} offers its sign-in page only to programs that are registered there, and this build of Postrider is not.` };
}

/** What is typed. The address counts only where the service itself is a part of it. */
export interface ClientEntry { issuer: string; id: string; secret: string }
export type ClientErrors = Partial<Record<keyof ClientEntry, string>>;

export const entryOf = (c: OAuthClient | null): ClientEntry => ({ issuer: c?.provider.type === 'custom' ? c.provider.issuer : '', id: c?.client_id ?? '', secret: c?.client_secret ?? '' });

/** Why something cannot be an id from there. */
function objection(provider: OAuthProvider, id: string): string | null {
  if (/\s/.test(id)) return 'There cannot be a space in it.';
  if (provider.type === 'google' && !id.endsWith('.apps.googleusercontent.com')) return 'An ID from Google ends with .apps.googleusercontent.com';
  if (provider.type === 'microsoft' && !/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id)) return 'An ID from Microsoft looks like 1a2b3c4d-0000-0000-0000-1a2b3c4d5e6f';
  return null;
}
/** `any`: which service it is, is entered as well. */
export function checkClient(provider: OAuthProvider, e: ClientEntry, any = false): ClientErrors {
  const { idName, secret } = guideTo(provider, null);
  const id = e.id.trim();
  const wrong: Record<keyof ClientEntry, string | null> = {
    issuer: any ? checkIssuer(e.issuer) : null,
    id: id === '' ? `Enter the ${idName.charAt(0).toLowerCase()}${idName.slice(1)}.` : objection(provider, id),
    secret: secret === 'needed' && e.secret.trim() === '' ? 'Enter the client secret.' : null,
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
