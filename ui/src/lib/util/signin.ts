// What to say when signing in fails, and next to which field. The engine's `message` is in plain words as
// well, but it does not know what is on the screen. The server's own words are for those who ask for them.
import type { AccountConfig, ApiError, OAuthProvider, ServerPart, SignIn } from '$lib/ipc/client';
import { providerName } from './provider';
import { canonicalHost, hostOf, isLoopback, otherWay, protocolNames, serverOf, tlsNames, type Field, type Kind } from './servers';

export interface Problem {
  kind: ApiError['kind'];
  part: ServerPart;
  /** The control it belongs to, or `null` if it is about none of them. */
  at: Field | 'password' | 'smtp_password' | null;
  text: string;
  /** What it usually is, likeliest first. */
  reasons: string[];
  /** What engine and server said, as far as the text does not repeat it. */
  detail: string | null;
}

/** What has to be entered, as it is called within a sentence. */
export const secrets: Record<SignIn['type'], string> = { password: 'password', app_password: 'app password', api_token: 'API token', oauth: 'sign-in' };
/** The same as the name of its field. */
export const secretLabel = (s: SignIn): string => secrets[s.type].charAt(0).toUpperCase() + secrets[s.type].slice(1);

/**
 * What the password fields contain. A token is of no use as a password and has a field of its own: many
 * providers show it only once, so it has to survive a look at another way to sign in.
 */
export interface Secrets { password: string; token: string; sending: string }
export const noSecrets: Readonly<Secrets> = { password: '', token: '', sending: '' };
export const fieldFor = (s: SignIn): 'password' | 'token' => (s.type === 'api_token' ? 'token' : 'password');
/** Whoever has entered a token and only then says that it is one need not enter it again. */
export function carry(secrets: Secrets, before: SignIn, now: SignIn): void {
  const [from, to] = [fieldFor(before), fieldFor(now)];
  if (from !== to && !secrets[to]) secrets[to] = secrets[from];
}

/** App passwords and tokens are often shown in groups, and copied with the spaces between them. A password is left as it is. */
export const cleanSecret = (s: SignIn, text: string): string => (s.type === 'app_password' || s.type === 'api_token' ? text.replace(/\s+/g, '') : text);
/** The password for sending: next to a token it is an ordinary one, in which every space counts. */
export const cleanSending = (s: SignIn, text: string): string => (s.type === 'app_password' ? cleanSecret(s, text) : text);

/** The engine's messages are headlines without a full stop, and here they stand between other sentences. */
export function sentence(text: string): string {
  const t = text.trim();
  return t === '' || /[.!?…:]$/.test(t) ? t : `${t}.`;
}

const ROLE: Record<ServerPart, string> = { incoming: 'the server for receiving', outgoing: 'the server for sending', filters: 'the server for filters' };

/** `separate`: a password of its own was entered for sending. */
export function explain(e: ApiError, config: AccountConfig, separate = false): Problem {
  const part = e.server ?? 'incoming';
  const { incoming, outgoing, sign_in } = config;
  const host = serverOf(config, part) ?? (sign_in.type === 'oauth' ? providerName(sign_in.provider) : 'The server');
  // Where one name stands for both, the name alone does not say which one refused.
  const who = part === 'incoming' ? host : `${host}, ${ROLE[part]},`;
  const protocol = protocolNames[incoming.protocol];
  const viaUrl = part !== 'filters' && (incoming.protocol === 'jmap' || incoming.protocol === 'ews') && (part === 'incoming' || outgoing.protocol === 'same_as_incoming');
  const server = part === 'filters' ? config.sieve : part === 'outgoing' ? (outgoing.protocol === 'smtp' ? outgoing.server : null) : 'server' in incoming ? incoming.server : null;
  const kind: Kind = part === 'filters' ? 'sieve' : part === 'outgoing' ? 'smtp' : incoming.protocol === 'pop3' ? 'pop3' : 'imap';
  const port = server ? ` on port ${server.port}` : '';
  const field = (f: 'host' | 'port' | 'tls' | 'auth'): Problem['at'] => (viaUrl ? 'incoming.url' : server ? `${part}.${f}` : null);
  /** A program like Proton Mail Bridge, which has a password of its own and may simply not be running. */
  const local = isLoopback(host);
  const other = server && kind !== 'sieve' ? otherWay(kind, server.tls) : null;
  const encryption = !other ? [] : [local ? `It may expect another kind of encryption, such as ${tlsNames[other.tls]}.` : `Many servers use ${tlsNames[other.tls]} on port ${other.port} instead.`];

  // Which side it is about, the engine says in front of it. Here the place says so.
  const said = e.message.trim().replace(/^(?:Receiving mail|Sending mail|Filters): /, '');
  const message = sentence(said);
  /** Where no connection comes about, the engine names the server. Without a name, somebody has answered. */
  const named = message.includes(canonicalHost(host)) || message.includes(host);
  const problem = (at: Problem['at'], text: string, reasons: string[] = [], used = false): Problem =>
    ({ kind: e.kind, part, at, text, reasons, detail: [used ? '' : said, e.detail?.trim() ?? ''].filter(Boolean).join('\n') || null });
  const withMessage = (at: Problem['at'], text: string, reasons: string[] = []) => problem(at, message ? `${text} ${message}` : text, reasons, true);

  switch (e.kind) {
    case 'auth': {
      const what = secrets[sign_in.type];
      // Often the engine knows more than that, for example that IMAP is switched off. Then nobody has to guess.
      const refusal = (at: Problem['at'], text: string, guesses: string[], known: string[] = []) =>
        (message === '' || /\bdid not accept\b/i.test(message) ? problem(at, text, guesses) : withMessage(at, text, known));
      if (sign_in.type === 'oauth') return refusal(null, `${who} did not accept the sign-in.`, ['Sign in again. The permission may have been declined, or taken back in the meantime.'], ['Sign in again, and allow what the page asks for.']);
      if (part === 'filters') return problem(null, `${who} did not accept this ${what}.`, ['You can go on without filters on the server. Everything else works all the same.']);
      if (part === 'outgoing' && outgoing.protocol === 'smtp') {
        return refusal('smtp_password', `${who} did not accept ${separate ? 'this password' : `your ${what}`}.`,
          [separate ? 'The user name for sending may be a different one.' : 'It may want one of its own. Then enter it here.', 'Sending from mail programs may have to be switched on first, on the website of the provider.']);
      }
      if (local) return refusal('password', `The program on this computer did not accept this ${what}.`, ['It has a password of its own, which it shows in its window. It is not the one for the website.']);
      return refusal('password', `${who} did not accept this ${what}.`, reasonsFor(sign_in, incoming.protocol, protocol), /\bapp password\b/i.test(message) ? ['You create it in the security settings of your account.'] : []);
    }
    case 'network':
      if (local && named) return problem(field('port'), `No program on this computer answers${port}.`, ['Start the program that your mail goes through, and sign in there first.']);
      // A server that is busy, or a proxy on the way. Nothing that was entered is wrong.
      if (!named) return withMessage(null, `${who} cannot be used right now.`, ['Try again in a few minutes.']);
      if (/\bcould not be found\b/i.test(message)) return problem(field('host'), message, ['Check the name for typing errors. If it is right, this computer may be offline.'], true);
      if (/\bno network connection\b/i.test(message)) return problem(null, message, ['Connect this computer to the internet, then try again.'], true);
      if (/\bencryption was being set up\b/i.test(message)) return problem(field('tls'), message, encryption, true);
      // There is such a computer, and nobody listens there.
      return problem(field('port'), message, encryption.length ? encryption : ['Check the address for typing errors, or try again later.'], true);
    case 'timeout': return local ? problem(field('tls'), `The program on this computer does not answer${port}.`, encryption) : problem(field('port'), `${who} does not answer${port}.`, encryption);
    case 'tls_required': {
      // The engine tells apart whether there is none, another kind, or one that was broken years ago.
      const text = named ? message : `There is no safe connection to ${port ? who + port : host}. ${message}`.trim();
      // Only on this very computer it may have been sent without.
      const sent = server?.tls === 'none' ? '' : ` Your ${secrets[sign_in.type]} was not sent.`;
      return problem(field('tls'), text + sent, [
        ...(/\boutdated\b/i.test(message) ? [] : encryption),
        `Postrider sends a password only where nobody else can read it on the way. If ${who} offers no safe connection at all, the account cannot be used here.`,
      ], true);
    }
    // Without a certificate to show there is nothing to decide.
    case 'certificate': return withMessage(field('host'), `The identity of ${host} cannot be confirmed.`, ['Only whoever runs the server can put this right.']);
    case 'protocol': return named ? problem(field('port'), message, ['The port may belong to something else.'], true)
      : problem(field('port'), `${who} answers${port}, but not in the way expected of ${part === 'filters' ? 'ManageSieve' : part === 'outgoing' && !viaUrl ? 'SMTP' : protocol}.`, [viaUrl ? 'The address may belong to something else.' : 'The port may belong to something else.']);
    case 'not_found': return viaUrl ? problem('incoming.url', `There is no ${protocol} service at this address.`) : withMessage(field('host'), `${who} was not found.`);
    case 'rate_limited': return withMessage(null, `${who} refuses further attempts for now.`, ['Wait a few minutes, then try again.']);
    case 'permission': return withMessage(null, `${who} does not let you in.`,
      part !== 'incoming' || !('server' in incoming) ? [] : [/\bswitched off\b/i.test(message) ? 'Usually you can switch it on in the mail settings on the website of the provider.' : switchedOff(protocol)]);
    case 'unsupported': {
      const chosen = server !== null && server.auth !== 'auto';
      return withMessage(viaUrl || chosen ? field('auth') : null, `${who} cannot be used like this.`, chosen ? ['With “Automatic” as the authentication, Postrider takes the best way that the server offers.'] : []);
    }
    default: return problem(null, message || 'That did not work.', [], true);
  }
}

const switchedOff = (protocol: string) => `${protocol} may be switched off. Look for it in the mail settings on the website of the provider.`;

function reasonsFor(signIn: SignIn, protocol: AccountConfig['incoming']['protocol'], name: string): string[] {
  const mail = protocol === 'imap' || protocol === 'pop3';
  if (signIn.type === 'app_password') return ['Copy it once more, or create a new one. It is not your normal password.', ...(mail ? [switchedOff(name)] : [])];
  if (signIn.type === 'api_token') return ['The token needs access to reading and to sending mail.', 'It may have expired, or it was deleted.'];
  if (protocol === 'ews') return ['The user name may have to be written as DOMAIN\\name.', 'With two-step verification, the normal password often works only in the browser.'];
  return [
    'With two-step verification, and with some providers always, mail programs need an app password. You create it in the security settings of your account.',
    ...(mail ? [switchedOff(name)] : []),
    'The user name may be different from the address.',
  ];
}

/** The browser came back without a permission, or did not come back. `opened`: it got that far. */
export function explainOAuth(e: ApiError, provider: OAuthProvider, opened = true): Problem {
  const name = providerName(provider);
  const message = sentence(e.message);
  const said = (text: string, more = e.message.trim()): Problem => ({ kind: e.kind, part: 'incoming', at: null, text, reasons: [], detail: [more, e.detail?.trim() ?? ''].filter(Boolean).join('\n') || null });
  // Nobody has been asked yet. The engine objects to something in the settings, and says to what.
  if (!opened && e.kind !== 'network') {
    // Who signs in at one company, and has the mail at another, would hand the one's key to the other.
    const reasons = e.kind === 'permission' ? ['Check the names of the servers, or choose another way to sign in.'] : [];
    return { ...said(message || 'The sign-in could not be started.', ''), reasons };
  }
  switch (e.kind) {
    case 'cancelled': return said('The sign-in in the browser was cancelled.');
    case 'timeout': return said('No answer came from the browser. Start again when you are ready.');
    case 'auth': case 'permission': return said(`${name} did not give Postrider access to your mail.`);
    // The engine names a service that somebody entered by its host alone.
    case 'network': return said(message.includes((provider.type === 'custom' && hostOf(provider.issuer)) || name) ? message : `Cannot reach ${name}. ${message}`.trim(), '');
    default: return said(message || 'That did not work.', '');
  }
}
/** The provider lets only programs in that are registered there. The contract has no kind of its own for this. */
export const wantsClient = (e: ApiError): boolean => (e.kind === 'invalid' || e.kind === 'unsupported') && /\bclient ID\b/i.test(e.message);
