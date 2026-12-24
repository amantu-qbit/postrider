// Proton Mail Bridge, the program that hands out the mail of Proton on this computer. The engine finds it
// (`accounts.find_bridge`); this is what follows from what it says.
import type { Account, AccountConfig, BridgePort, BridgeSearch, Candidate, CertificateProblem, ServerConfig } from '$lib/ipc/client';
import { domainOf } from './address';
import { fromConfig, isLoopback, type Servers } from './servers';

export const PROTON = 'Proton Mail Bridge';
/** Any other program on this computer that hands out mail. */
export const OTHER = 'another program'; // i18n: only a mark, never shown
export const DOWNLOAD = 'https://proton.me/mail/bridge';
const HOST = '127.0.0.1';
const USUAL = { imap: { port: 1143, tls: 'start_tls' }, smtp: { port: 1025, tls: 'start_tls' } } satisfies Record<string, BridgePort>;
const DOMAINS = ['proton.me', 'protonmail.com', 'pm.me', 'protonmail.ch'];

/** Discovery has found out that the mail is at Proton, by the address or by whom its domain is delivered to. */
export const leadsToBridge = (provider: string, c: Candidate): boolean =>
  provider === 'Proton Mail' && 'server' in c.config.incoming && isLoopback(c.config.incoming.server.host);

export function configFor(email: string, imap: BridgePort, smtp: BridgePort): AccountConfig {
  const at = ({ port, tls }: BridgePort): ServerConfig => ({ host: HOST, port, tls, username: email, auth: 'auto' });
  return { incoming: { protocol: 'imap', server: at(imap) }, outgoing: { protocol: 'smtp', server: at(smtp) }, sieve: null, sign_in: { type: 'password' } };
}
/** What the form for all servers starts with: what was found, or what is usual. DavMail has the same ports, without encryption. */
export function serversFor(email: string, found: BridgeSearch | null): Servers {
  const other = found?.other;
  const plain = other?.name === 'DavMail';
  const [imap, smtp] = [found?.imap ?? { ...USUAL.imap, ...(plain && { port: other!.port }) }, found?.smtp ?? USUAL.smtp];
  const as = (p: BridgePort): BridgePort => (plain ? { ...p, tls: 'none' } : p);
  return fromConfig(configFor(email, as(imap), as(smtp)));
}

/** Bridge signs its certificate itself. Whoever has given it another one has a reason, and is asked like everybody else. */
export const isOwn = (c: CertificateProblem): boolean => c.can_trust && c.host === HOST && c.issuer === c.subject && /\bProton AG\b/.test(c.subject);

/** The certificate that was accepted before for a program on this computer, if this is another one. */
export function replaced(c: CertificateProblem, accepted: readonly CertificateProblem[]): CertificateProblem | null {
  if (!isLoopback(c.host)) return null;
  const before = accepted.filter((x) => isLoopback(x.host));
  return before.some((x) => x.sha256 === c.sha256) ? null : (before.find((x) => x.port === c.port) ?? null);
}

/** The program on this computer that an account gets its mail through, `PROTON` or `OTHER`, or `null` if there is none. */
export function programOf(a: Account): string | null {
  const { incoming } = a.config;
  if (!('server' in incoming) || !isLoopback(incoming.server.host)) return null;
  const { port, tls } = incoming.server;
  const known = a.certificate_exceptions.filter((c) => isLoopback(c.host));
  const proton = known.some((c) => /\bProton\b/.test(c.subject)) || DOMAINS.includes(domainOf(a.email)) || (known.length === 0 && tls !== 'none' && port === USUAL.imap.port);
  return proton ? PROTON : OTHER;
}
/** It does not answer. Bridge also stops listening while the computer is offline, and then that is what to say. */
export const isDown = (error: { kind: string } | null | undefined): boolean => error?.kind === 'network' && navigator.onLine !== false;
