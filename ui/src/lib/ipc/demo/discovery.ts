// How the demo behaves when an account is added. Real providers get their real choices, in the words of
// the real engine (crates/discover); a few made-up domains stand for the cases the interface has to
// handle. Everything else accepts any password.
import type { AccountConfig, ApiError, BridgeSearch, Candidate, CertificateProblem, Discovery, OAuthClient, OAuthProvider, ProviderCaps, ServerConfig, ServerPart, SignIn, TlsMode } from '../api.gen';

const DEMO = 'This is a demo. Any password works, and nothing is sent anywhere.';
const server = (host: string, port: number, username: string, tls: TlsMode = 'implicit'): ServerConfig => ({ host, port, tls, username, auth: 'auto' });
const mail = (email: string, imap: string, smtp: string, sign_in: SignIn): AccountConfig => ({
  incoming: { protocol: 'imap', server: server(imap, 993, email) }, outgoing: { protocol: 'smtp', server: server(smtp, 465, email) }, sieve: null, sign_in,
});
const candidate = (label: string, config: AccountConfig, more: Partial<Candidate> = {}): Candidate => ({
  label, config, source: 'built_in', needs_client_id: false, hint: null, help_url: null, unverified_hosts: [], ...more,
});

export function discover(email: string, clients: OAuthClient[]): Discovery {
  const domain = email.split('@')[1]?.toLowerCase() ?? '';
  const oauth = (provider: OAuthProvider) => ({ sign_in: { type: 'oauth', provider } as SignIn, needs_client_id: !clients.some((c) => c.provider.type === provider.type) });
  const same = { protocol: 'same_as_incoming' } as const;

  switch (domain) {
    case 'gmail.com': case 'googlemail.com': {
      const google = oauth({ type: 'google' });
      return { provider: 'Google', candidates: [
        candidate('Sign in with Google', mail(email, 'imap.gmail.com', 'smtp.gmail.com', google.sign_in), { needs_client_id: google.needs_client_id }),
        candidate('IMAP with an app password', mail(email, 'imap.gmail.com', 'smtp.gmail.com', { type: 'app_password' }), {
          hint: 'Turn on 2-Step Verification for your Google account, then create an app password for this program.', help_url: 'https://myaccount.google.com/apppasswords',
        }),
      ] };
    }
    case 'outlook.com': case 'hotmail.com': case 'live.com': {
      const ms = oauth({ type: 'microsoft' });
      return { provider: 'Outlook.com', candidates: [
        candidate('Sign in with Microsoft', { incoming: { protocol: 'graph' }, outgoing: same, sieve: null, sign_in: ms.sign_in }, { needs_client_id: ms.needs_client_id }),
        candidate('IMAP, signing in with Microsoft', mail(email, 'outlook.office365.com', 'smtp-mail.outlook.com', ms.sign_in), { needs_client_id: ms.needs_client_id, hint: 'Switch on IMAP first, in the settings of Outlook.com under Mail, Forwarding and IMAP.' }),
      ] };
    }
    case 'fastmail.com':
      return { provider: 'Fastmail', candidates: [
        candidate('JMAP with an API token', { incoming: { protocol: 'jmap', session_url: 'https://api.fastmail.com/jmap/session', username: email }, outgoing: same, sieve: null, sign_in: { type: 'api_token' } }, {
          hint: 'Create an API token in the settings of Fastmail under Privacy & Security, with access to email and to sending.', help_url: 'https://www.fastmail.com/help/articles/5254602856719/',
        }),
        candidate('IMAP with an app password', mail(email, 'imap.fastmail.com', 'smtp.fastmail.com', { type: 'app_password' }), {
          hint: 'Create an app password in the settings of Fastmail under Privacy & Security; the Basic plan does not have them.', help_url: 'https://www.fastmail.help/hc/en-us/articles/360058752854-App-passwords',
        }),
      ] };
    case 'icloud.com': case 'me.com':
      return { provider: 'iCloud', candidates: [candidate('IMAP with an app password', {
        // Receiving wants the first part of the address, sending all of it.
        incoming: { protocol: 'imap', server: server('imap.mail.me.com', 993, email.split('@')[0]!) }, outgoing: { protocol: 'smtp', server: server('smtp.mail.me.com', 587, email, 'start_tls') }, sieve: null, sign_in: { type: 'app_password' },
      }, { hint: 'Create an app-specific password for your Apple Account; the normal password does not work here.', help_url: 'https://support.apple.com/en-us/102654' })] };
    case 'proton.me': case 'protonmail.com':
      return { provider: 'Proton Mail', candidates: [candidate('IMAP · 127.0.0.1', {
        incoming: { protocol: 'imap', server: server('127.0.0.1', 1143, email, 'start_tls') }, outgoing: { protocol: 'smtp', server: server('127.0.0.1', 1025, email, 'start_tls') }, sieve: null, sign_in: { type: 'password' },
      }, { hint: 'Needs the program Proton Mail Bridge on this computer, which comes with paid plans; enter the password that Bridge shows.', help_url: 'https://proton.me/mail/bridge' })] };
    case 'tuta.com': throw { kind: 'unsupported', message: 'Tuta does not let other programs read or send its mail' } satisfies ApiError;
    case 'pop.example':
      return { provider: domain, candidates: [candidate('POP3 · mail.pop.example', {
        incoming: { protocol: 'pop3', server: server('mail.pop.example', 995, email), keep_days: null }, outgoing: { protocol: 'smtp', server: server('mail.pop.example', 465, email) }, sieve: null, sign_in: { type: 'password' },
      }, { source: 'dns' })] };
    case 'exchange.example': case 'intranet.example':
      return { provider: domain, candidates: [candidate(`Exchange · mail.${domain}`, {
        incoming: { protocol: 'ews', url: `https://mail.${domain}/EWS/Exchange.asmx`, username: email }, outgoing: same, sieve: null, sign_in: { type: 'password' },
      }, { source: 'autodiscover' })] };
    case 'hosted.example':
      return { provider: domain, candidates: [candidate('IMAP · mx.cheaphost.example', mail(email, 'mx.cheaphost.example', 'mx.cheaphost.example', { type: 'password' }), { source: 'dns', unverified_hosts: ['mx.cheaphost.example'] })] };
    // Somebody who runs a sign-in service of their own. Postrider is not known there either.
    case 'company.example': {
      const provider: OAuthProvider = { type: 'custom', issuer: 'https://login.company.example' };
      const needs_client_id = !clients.some((c) => c.provider.type === 'custom' && c.provider.issuer === provider.issuer);
      return { provider: domain, candidates: [candidate('Sign in with login.company.example', mail(email, 'imap.company.example', 'smtp.company.example', { type: 'oauth', provider }), { source: 'dns', needs_client_id })] };
    }
    case 'nothing.example': return { provider: domain, candidates: [] };
    case 'offline.example': throw { kind: 'network', message: 'Nobody who might know the settings could be reached' } satisfies ApiError;
    default:
      return { provider: domain, candidates: [candidate(`IMAP · imap.${domain}`, mail(email, `imap.${domain}`, `smtp.${domain}`, { type: 'password' }), { source: 'dns', hint: DEMO })] };
  }
}

/** Proton Mail Bridge, as it would run on the computer of the user. */
export interface DemoBridge { running: boolean; imap: number; smtp: number; tls: TlsMode; sha256: string; /** Another program that has the port for IMAP. */ other: string | null }
export const BRIDGE: DemoBridge = { running: true, imap: 1143, smtp: 1025, tls: 'start_tls', sha256: 'a81f03d6c2947be5108e7f3a5cd49b62e07f15a9d3846bc2f95e10d7836ab4c1', other: null };
/** The real engine looks at five ports, and at one that was typed. */
export function findBridge(b: DemoBridge, imap_port: number | null, smtp_port: number | null, trusted: { has(exception: string): boolean }): BridgeSearch {
  const at = (port: number, typed: number | null, usual: number) => (typed === null ? port >= usual && port < usual + 5 : port === typed);
  const imap = b.running && at(b.imap, imap_port, 1143);
  const certificate = imap ? certificateOf('127.0.0.1', b.imap, b.sha256) : null;
  return {
    imap: imap ? { port: b.imap, tls: b.tls } : null, smtp: imap && at(b.smtp, smtp_port, 1025) ? { port: b.smtp, tls: b.tls } : null,
    certificate: certificate && !trusted.has(exceptionKey(certificate.host, certificate.port, certificate.sha256)) ? certificate : null,
    other: !imap && b.other !== null ? { port: imap_port ?? 1143, name: b.other || null } : null,
  };
}

const hostOf = (c: AccountConfig) => ('server' in c.incoming ? c.incoming.server.host : null);

/** Servers that cannot prove who they are. Every other one can. */
function certificateOf(host: string, port: number, bridge = BRIDGE.sha256): CertificateProblem | null {
  const problem = (sha256: string, subject: string, issuer: string, reason: string, can_trust = true): CertificateProblem =>
    ({ host, port, sha256, subject, issuer, not_after: Math.floor(Date.now() / 1000) + 200 * 86_400, reason, can_trust });
  const own = 'self-signed certificate';
  if (host === '127.0.0.1') return problem(bridge, 'CN=127.0.0.1,OU=Proton Mail,O=Proton AG,C=CH', 'CN=127.0.0.1,OU=Proton Mail,O=Proton AG,C=CH', own);
  // All its servers have the same one.
  if (host.endsWith('selfsigned.example')) return problem('5f3ad0c1b7e24f9688d1c0a4e6b2937f10c5d8ea42b7f6931e08ac5d7b94f260', 'CN=selfsigned.example', 'CN=selfsigned.example', own);
  if (host.endsWith('pinned.example')) return problem('0d92c7ab36e1f58422b90c7d14fa6e8375c3ab09e6d7124f81b05c9ad3e7f640', `CN=${host}`, `CN=${host}`, own, false);
  if (host.endsWith('intranet.example')) return problem('c47e19b05fd2a863e90b7c1d25a4f8367d80e2c51ab96f743b0ed58c6a17f29e', `CN=${host},O=Intranet`, 'CN=Intranet Root CA,O=Intranet', 'issued by an authority this computer does not trust');
  return null;
}
export const exceptionKey = (host: string, port: number, sha256: string): string => `${host} ${port} ${sha256}`;

/** Throws what a server would answer. The passwords `wrong`, `smtp` and `sieve` are refused, each by another server. */
export function signIn(config: AccountConfig, password: string | null, smtp_password: string | null, trusted: { has(exception: string): boolean }, bridge = BRIDGE): void {
  const { incoming, outgoing, sieve } = config;
  const visit = (part: ServerPart, host: string, port: number) => {
    if (host === '127.0.0.1' && !bridge.running) throw { kind: 'network', message: `${host} refused the connection on port ${port}`, server: part } satisfies ApiError;
    const certificate = certificateOf(host, port, bridge.sha256);
    if (certificate && !trusted.has(exceptionKey(host, port, certificate.sha256))) throw { kind: 'certificate', message: `${host} cannot prove its identity`, certificate, server: part } satisfies ApiError;
  };
  const refuse = (part: ServerPart, message: string, detail: string) => { throw { kind: 'auth', message, detail, server: part } satisfies ApiError; };

  if ('server' in incoming) visit('incoming', incoming.server.host, incoming.server.port);
  else if (incoming.protocol !== 'graph') visit('incoming', new URL(incoming.protocol === 'ews' ? incoming.url : incoming.session_url).hostname, 443);
  if (password === 'wrong') refuse('incoming', 'The server did not accept the user name or password', '[AUTHENTICATIONFAILED] Invalid credentials (Failure)');
  if (outgoing.protocol === 'smtp') visit('outgoing', outgoing.server.host, outgoing.server.port);
  const sending = smtp_password ?? password;
  if (sending === 'smtp' || sending === 'wrong') refuse('outgoing', 'The server did not accept the sign-in for sending', '535 5.7.8 Username and Password not accepted');
  if (password === 'sieve' && sieve) refuse('filters', 'The server did not accept the user name or password', 'NO "Authentication failed."');
}

export function capsOf(config: AccountConfig): ProviderCaps {
  const p = config.incoming.protocol;
  const full = p === 'jmap' || p === 'imap';
  return {
    multi_mailbox: p === 'jmap' || hostOf(config) === 'imap.gmail.com', keywords: full, push: p !== 'pop3', server_search: p !== 'pop3', server_threads: p !== 'imap' && p !== 'pop3', quota: full,
    submission: p === 'jmap' || p === 'graph' || p === 'ews', auto_saves_sent: false, vacation: p === 'imap' ? config.sieve !== null : p !== 'pop3', create_mailboxes: p !== 'pop3', drop_box: p === 'pop3',
    features: { imap: ['IDLE', 'CONDSTORE', 'QRESYNC', 'MOVE', 'COMPRESS'], pop3: ['UIDL', 'TOP'], jmap: ['EventSource', 'EmailSubmission'], graph: ['Delta'], ews: ['Streaming'] }[p],
  };
}
