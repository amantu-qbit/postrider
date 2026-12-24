// The connection of an account as a form: what it starts with, how its fields depend on each other, and
// what is wrong with them. `components/account/ServerForm` shows it. Passwords are none of its business.
//
//   let servers = $state.raw(fromConfig(account.config));
//   <ServerForm value={servers} onchange={(v) => (servers = v)} errors={check(servers)} />
//   rpc('accounts.update', { …, config: toConfig(servers) })
import type { AccountConfig, AuthMethod, Incoming, ServerConfig, ServerPart, SignIn, TlsMode } from '$lib/ipc/client';

export type Protocol = Incoming['protocol'];
/** Protocols where host, port and encryption are entered. The others have an address, or need nothing. */
export type Kind = 'imap' | 'pop3' | 'smtp' | 'sieve';

/** One server as it is typed, hence the port as text. */
export interface Endpoint { host: string; port: string; tls: TlsMode; auth: AuthMethod }

/**
 * Everything the form knows, also about protocols that are not chosen: looking at another one, or
 * switching something off, loses nothing.
 */
export interface Servers {
  protocol: Protocol;
  /** For whichever protocol is chosen; it is the same person. */
  username: string;
  imap: Endpoint;
  pop3: Endpoint;
  /** How long a drop box keeps what was downloaded. */
  keep: 'until_deleted' | 'days' | 'not';
  days: string;
  jmap: string;
  ews: string;
  /** Send through a server of its own, although the protocol could do it. */
  separate: boolean;
  smtp: Endpoint;
  smtpUsername: string;
  /** Filters and the automatic reply run on the server (ManageSieve). */
  filters: boolean;
  sieve: Endpoint;
  sieveUsername: string;
  signIn: SignIn;
  /** Where to sign in with a provider that is not in the list. */
  issuer: string;
}

export type Field = `${ServerPart}.${'host' | 'port' | 'tls' | 'auth' | 'username'}` | 'incoming.url' | 'incoming.days' | 'issuer';
export type Errors = Partial<Record<Field, string>>;

const PORTS: Record<Kind, Record<TlsMode, number>> = {
  imap: { implicit: 993, start_tls: 143, none: 143 },
  pop3: { implicit: 995, start_tls: 110, none: 110 },
  smtp: { implicit: 465, start_tls: 587, none: 25 },
  sieve: { implicit: 4190, start_tls: 4190, none: 4190 },
};
export const protocolNames: Record<Protocol, string> = { imap: 'IMAP', pop3: 'POP3', jmap: 'JMAP', graph: 'Microsoft Graph', ews: 'Exchange' };
export const tlsNames: Record<TlsMode, string> = { implicit: 'SSL/TLS', start_tls: 'STARTTLS', none: 'None' };
const PATHS = { jmap: '/.well-known/jmap', ews: '/EWS/Exchange.asmx' };

const endpoint = (kind: Kind, tls: TlsMode = 'implicit', host = ''): Endpoint => ({ host, port: String(PORTS[kind][tls]), tls, auth: 'auto' });

export function blank(email = ''): Servers {
  return {
    protocol: 'imap', username: email, imap: endpoint('imap'), pop3: endpoint('pop3'), keep: 'until_deleted', days: '14', jmap: '', ews: '',
    separate: false, smtp: endpoint('smtp'), smtpUsername: email, filters: false, sieve: endpoint('sieve', 'start_tls'), sieveUsername: email,
    signIn: { type: 'password' }, issuer: '',
  };
}

const typed = (s: ServerConfig): Endpoint => ({ host: s.host, port: String(s.port), tls: s.tls, auth: s.auth });

/** Who signs in to receive mail, or `null` where nobody is named because the browser settles it. */
export const usernameOf = ({ incoming }: AccountConfig): string | null =>
  ('server' in incoming ? incoming.server.username : 'username' in incoming ? incoming.username : null);

export function fromConfig(config: AccountConfig, email = ''): Servers {
  const { incoming, outgoing, sieve, sign_in } = config;
  const s: Servers = { ...blank(usernameOf(config) || email), protocol: incoming.protocol, signIn: sign_in };
  if (incoming.protocol === 'imap') s.imap = typed(incoming.server);
  else if (incoming.protocol === 'jmap') s.jmap = incoming.session_url;
  else if (incoming.protocol === 'ews') s.ews = incoming.url;
  else if (incoming.protocol === 'pop3') {
    s.pop3 = typed(incoming.server);
    s.keep = incoming.keep_days === null ? 'until_deleted' : incoming.keep_days === 0 ? 'not' : 'days';
    if (incoming.keep_days) s.days = String(incoming.keep_days);
  }
  if (outgoing.protocol === 'smtp') Object.assign(s, { separate: sendsItself(incoming.protocol), smtp: typed(outgoing.server), smtpUsername: outgoing.server.username });
  if (sieve) Object.assign(s, { filters: true, sieve: typed(sieve), sieveUsername: sieve.username });
  if (sign_in.type === 'oauth' && sign_in.provider.type === 'custom') s.issuer = sign_in.provider.issuer;
  return s;
}

/** Starts from the first configuration, and knows what the others say about the protocols it does not use. */
export function fromConfigs(configs: readonly AccountConfig[], email: string): Servers {
  const [first, ...others] = configs.map((c) => fromConfig(c, email));
  if (!first) return blank(email);
  const s = { ...first };
  const seen = new Set<Protocol>([s.protocol]);
  for (const o of others) {
    if (!s.smtp.host && o.smtp.host) Object.assign(s, { smtp: o.smtp, smtpUsername: o.smtpUsername });
    if (seen.has(o.protocol)) continue;
    seen.add(o.protocol);
    if (o.protocol === 'imap') s.imap = o.imap;
    else if (o.protocol === 'pop3') Object.assign(s, { pop3: o.pop3, keep: o.keep, days: o.days });
    else if (o.protocol === 'jmap') s.jmap = o.jmap;
    else if (o.protocol === 'ews') s.ews = o.ews;
  }
  return s;
}

export function toConfig(s: Servers): AccountConfig {
  const sign_in = signInOf(s);
  const server = (e: Endpoint, username: string): ServerConfig => ({ host: e.host.trim(), port: Number(e.port), tls: e.tls, username: username.trim(), auth: methodFor(sign_in, e.auth) });
  const incoming = ((): Incoming => {
    switch (s.protocol) {
      case 'imap': return { protocol: 'imap', server: server(s.imap, s.username) };
      case 'pop3': return { protocol: 'pop3', server: server(s.pop3, s.username), keep_days: s.keep === 'until_deleted' ? null : s.keep === 'not' ? 0 : Number(s.days) };
      case 'jmap': return { protocol: 'jmap', session_url: s.jmap.trim(), username: s.username.trim() };
      case 'ews': return { protocol: 'ews', url: s.ews.trim(), username: s.username.trim() };
      case 'graph': return { protocol: 'graph' };
    }
  })();
  return {
    incoming, sign_in, outgoing: usesSmtp(s) ? { protocol: 'smtp', server: server(s.smtp, s.smtpUsername) } : { protocol: 'same_as_incoming' },
    sieve: s.filters && canFilter(s) ? server(s.sieve, s.sieveUsername) : null,
  };
}

// ── How to sign in ──

/** The protocol can send, too. IMAP and POP3 only fetch. */
export const sendsItself = (p: Protocol): boolean => p === 'jmap' || p === 'graph' || p === 'ews';
/** Microsoft issues a token either for Graph or for SMTP, so with Graph there is no choice. */
export const usesSmtp = (s: Servers): boolean => !sendsItself(s.protocol) || (s.separate && s.protocol !== 'graph');

/** There can be a server for filters next to it. Google and Microsoft have none, and a token for JMAP is good for nothing else. */
export const canFilter = (s: Servers): boolean => s.protocol === 'imap' || s.protocol === 'pop3' || (s.protocol === 'jmap' && signInOf(s).type !== 'api_token');

const browser = (...types: ('google' | 'microsoft' | 'fastmail')[]): SignIn[] => types.map((type) => ({ type: 'oauth', provider: { type } }));
const CUSTOM: SignIn = { type: 'oauth', provider: { type: 'custom', issuer: '' } };
/**
 * The ways to sign in that work with a protocol, the usual one first. Yahoo lets no program like this one use
 * its sign-in page, and Microsoft gives permission for Graph, IMAP and POP3, but no longer for Exchange.
 */
export const signIns: Record<Protocol, readonly SignIn[]> = {
  imap: [{ type: 'password' }, ...browser('google', 'microsoft', 'fastmail'), CUSTOM],
  pop3: [{ type: 'password' }, ...browser('google', 'microsoft', 'fastmail'), CUSTOM],
  jmap: [{ type: 'password' }, { type: 'api_token' }, ...browser('fastmail'), CUSTOM],
  graph: browser('microsoft'),
  ews: [{ type: 'password' }],
};
/** Names a way to sign in, whoever the issuer is. An app password is a password to the form. */
export const signInKey = (s: SignIn): string => (s.type === 'oauth' ? s.provider.type : s.type === 'app_password' ? 'password' : s.type);

/** The chosen way, or the usual one if the protocol does not know it. The choice itself is kept for the way back. */
export function signInOf(s: Servers): SignIn {
  const fits = signIns[s.protocol].some((x) => signInKey(x) === signInKey(s.signIn));
  if (!fits) return signIns[s.protocol][0]!;
  return s.signIn.type === 'oauth' && s.signIn.provider.type === 'custom' ? { type: 'oauth', provider: { type: 'custom', issuer: s.issuer.trim() } } : s.signIn;
}
/** A mechanism that does not fit the credential would only fail. */
export function methodFor(signIn: SignIn, auth: AuthMethod): AuthMethod {
  return (signIn.type === 'oauth') === (auth === 'o_auth2') ? auth : 'auto';
}

// ── How fields depend on each other ──

/** A server typed for one protocol is the best guess for the next. Whatever was typed there before stays. */
export function withProtocol(s: Servers, protocol: Protocol): Servers {
  const next: Servers = { ...s, protocol };
  const from = s.protocol === 'imap' || s.protocol === 'pop3' ? s[s.protocol] : null;
  const host = from?.host ?? hostOf(s.protocol === 'jmap' ? s.jmap : s.protocol === 'ews' ? s.ews : '') ?? '';
  if (!host) return next;
  if ((protocol === 'imap' || protocol === 'pop3') && !s[protocol].host) next[protocol] = { ...endpoint(protocol, from?.tls ?? 'implicit', host), auth: from?.auth ?? 'auto' };
  // `imap.example.com` hardly answers to HTTPS.
  else if ((protocol === 'jmap' || protocol === 'ews') && !s[protocol] && !/^(?:imap|pop)/i.test(host)) next[protocol] = `https://${host}${PATHS[protocol]}`;
  return next;
}
/** The port follows the encryption unless it is an unusual one, which somebody chose. */
export function withTls(kind: Kind, e: Endpoint, tls: TlsMode): Endpoint {
  const usual = e.port.trim() === '' || Number(e.port) === PORTS[kind][e.tls];
  return { ...e, tls, port: usual ? String(PORTS[kind][tls]) : e.port };
}
/** The other servers follow as long as they had the same name. */
export function withUsername(s: Servers, username: string): Servers {
  const follow = (other: string) => (other === s.username ? username : other);
  return { ...s, username, smtpUsername: follow(s.smtpUsername), sieveUsername: follow(s.sieveUsername) };
}
/** One name for every server. Where they really have different ones, each has its own line in the form. */
export const withOneUsername = (s: Servers, username: string): Servers => ({ ...s, username, smtpUsername: username, sieveUsername: username });
/** The same for a configuration that was found. */
export function configWithUsername(config: AccountConfig, username: string): AccountConfig {
  const { incoming, outgoing, sieve } = config;
  return {
    ...config,
    incoming: 'server' in incoming ? { ...incoming, server: { ...incoming.server, username } } : 'username' in incoming ? { ...incoming, username } : incoming,
    outgoing: outgoing.protocol === 'smtp' ? { ...outgoing, server: { ...outgoing.server, username } } : outgoing,
    sieve: sieve && { ...sieve, username },
  };
}
/** The user name is the address, or with some providers its first part, unless somebody says otherwise. */
export function nameWithAddress(name: string, before: string, email: string): string {
  const forms = (e: string) => {
    const at = e.lastIndexOf('@');
    return at < 0 ? [e] : [e, e.slice(0, at), `${e.slice(0, at)}@${canonicalHost(e.slice(at + 1))}`];
  };
  // While an address is typed anew it has no first part for a moment. That is no reason to lose a name.
  return name === '' ? email : forms(email)[forms(before).indexOf(name)] || name;
}
export function withAddress(s: Servers, before: string, email: string): Servers {
  const follow = (name: string) => nameWithAddress(name, before, email);
  return { ...s, username: follow(s.username), smtpUsername: follow(s.smtpUsername), sieveUsername: follow(s.sieveUsername) };
}

/** Tidies up what was typed and fills in what follows from it. Meant for the moment a field is left. */
export function settle(s: Servers): Servers {
  const next: Servers = { ...s, imap: tidy(s.imap), pop3: tidy(s.pop3), smtp: tidy(s.smtp), sieve: tidy(s.sieve), jmap: complete('jmap', s.jmap), ews: complete('ews', s.ews) };
  const issuer = s.issuer.trim().replace(/^([a-z]+:\/\/)?[^/?#]*@/i, '$1');
  if (issuer) next.issuer = /^[a-z]+:\/\//i.test(issuer) ? issuer : `https://${issuer}`;
  const host = s.protocol === 'imap' || s.protocol === 'pop3' ? next[s.protocol].host : s.protocol === 'jmap' ? (hostOf(next.jmap) ?? '') : '';
  if (host && s.protocol !== 'jmap' && !next.smtp.host) next.smtp.host = host.replace(/^(?:imaps?|pop3?s?)\./i, 'smtp.');
  if (host && next.filters && !next.sieve.host) next.sieve.host = host;
  return next;
}
/** People paste `https://mail.example.com/` and `mail.example.com:993`. */
function tidy(e: Endpoint): Endpoint {
  let host = e.host.trim().replace(/^[a-z]+:\/\//i, '').replace(/[/?#].*$/, '').replace(/\.$/, '');
  let port = e.port.trim();
  const bracketed = /^\[([^\]]+)\](?::(\d+))?$/.exec(host);
  const plain = /^([^:]+):(\d+)$/.exec(host);
  if (bracketed ?? plain) {
    host = (bracketed ?? plain)![1]!;
    port = (bracketed ?? plain)![2] ?? port;
  }
  return { ...e, host: host.toLowerCase(), port };
}
function complete(kind: 'jmap' | 'ews', text: string): string {
  const t = text.trim();
  if (!t) return '';
  try {
    const u = new URL(/^[a-z]+:\/\//i.test(t) ? t : `https://${t}`);
    // `https://name:password@host/…`: a password has no place in the settings, and a name could pass for the host.
    u.username = u.password = '';
    return u.pathname === '/' && !u.search ? `${u.origin}${PATHS[kind]}` : u.href;
  } catch {
    return t;
  }
}

/** One spelling for every host, so that two of them can be compared: that of the DNS, without the final dot. */
export function canonicalHost(host: string): string {
  const h = host.trim().toLowerCase().replace(/\.$/, '').replace(/^\[(.*)\]$/, '$1');
  try { return new URL(`https://${h.includes(':') ? `[${h}]` : h}`).hostname.replace(/^\[(.*)\]$/, '$1'); } catch { return h; }
}

// ── What is wrong ──

/** This very computer: the only place where a password may go without encryption. */
export const isLoopback = (host: string): boolean => /^(?:(?:[^.\s]+\.)*localhost|127(?:\.\d{1,3}){3}|::1)$/i.test(host.trim().replace(/^\[(.*)\]$/, '$1').replace(/\.$/, ''));

const HOST = /^(?:[\p{L}\p{N}_](?:[\p{L}\p{N}_-]*[\p{L}\p{N}_])?\.)*[\p{L}\p{N}_](?:[\p{L}\p{N}_-]*[\p{L}\p{N}_])?$/u;
const IPV6 = /^(?=(?:[^:]*:){2})[\da-f:.]+$/i;

const NO_NAME = 'Enter the user name. It is often the address.';

function checkEndpoint(part: ServerPart, e: Endpoint, username: string, errors: Errors): void {
  const host = e.host.trim();
  if (!host) errors[`${part}.host`] = 'Enter the name of the server.';
  else if (host.includes('@')) errors[`${part}.host`] = 'This is an address. A server has a name like mail.example.com.';
  else if (!HOST.test(host) && !IPV6.test(host)) errors[`${part}.host`] = 'This is not the name of a server. It looks like mail.example.com.';
  if (!/^\s*\d{1,5}\s*$/.test(e.port) || Number(e.port) < 1 || Number(e.port) > 65535) errors[`${part}.port`] = 'The port is a number from 1 to 65535.';
  if (e.tls === 'none' && !isLoopback(host)) errors[`${part}.tls`] = 'Without encryption, others could read your password on the way. That is only possible with a server on this computer.';
  // Some servers for sending ask nobody for a name, such as the one that a company has in its own network.
  if (part !== 'outgoing' && !username.trim()) errors[`${part}.username`] = NO_NAME;
}
/** `null` if it can be used. Plain HTTP is left to this computer, like everywhere else. */
function checkUrl(text: string, example: string): string | null {
  const t = text.trim();
  if (!t) return `Enter the address, for example ${example}`;
  try {
    const u = new URL(t);
    if (u.username || u.password) return 'User name and password do not belong into the address.';
    if (u.protocol === 'https:' || (u.protocol === 'http:' && isLoopback(u.hostname))) return null;
    return 'The address has to begin with https://, so that nobody can read your password on the way.';
  } catch {
    return `This is not an address. It looks like ${example}`;
  }
}
/** The address of a sign-in service. It names the service as well, so there is nothing to it but host and path. */
export function checkIssuer(text: string): string | null {
  const wrong = checkUrl(text, 'https://login.example.com');
  if (wrong) return wrong;
  const u = new URL(text.trim());
  if (u.protocol !== 'https:') return 'The address of a sign-in service always begins with https://';
  return u.search || u.hash ? 'Leave out what stands behind the ? or #.' : null;
}

/** Empty if everything that is needed is there and can be right. */
export function check(s: Servers): Errors {
  const errors: Errors = {};
  if (s.protocol === 'imap' || s.protocol === 'pop3') checkEndpoint('incoming', s[s.protocol], s.username, errors);
  if (s.protocol === 'jmap' || s.protocol === 'ews') {
    const url = checkUrl(s[s.protocol], `https://mail.example.com${PATHS[s.protocol]}`);
    if (url) errors['incoming.url'] = url;
    // A token says by itself whose it is.
    if (!s.username.trim() && signInKey(signInOf(s)) === 'password') errors['incoming.username'] = NO_NAME;
  }
  if (s.protocol === 'pop3' && s.keep === 'days' && !(/^\s*\d{1,4}\s*$/.test(s.days) && Number(s.days) > 0)) errors['incoming.days'] = 'Enter a number of days from 1 to 9999.';
  if (usesSmtp(s)) checkEndpoint('outgoing', s.smtp, s.smtpUsername, errors);
  if (s.filters && canFilter(s)) checkEndpoint('filters', s.sieve, s.sieveUsername, errors);
  const signIn = signInOf(s);
  if (signIn.type === 'oauth' && signIn.provider.type === 'custom') {
    const issuer = checkIssuer(s.issuer);
    if (issuer) errors.issuer = issuer;
  }
  return errors;
}

/** Something to know about a port that is possible but unusual, or `null`. */
export function portHint(kind: Kind, e: Endpoint): string | null {
  const port = Number(e.port);
  const other = (['implicit', 'start_tls'] as const).find((t) => t !== e.tls && PORTS[kind][t] === port && PORTS[kind][e.tls] !== port);
  return other && e.tls !== 'none' ? `Port ${port} usually goes with ${tlsNames[other]}.` : null;
}
/** The usual port with the other kind of encryption, for when this one is refused. */
export const otherWay = (kind: Kind, tls: TlsMode): { tls: TlsMode; port: number } => {
  const other: TlsMode = tls === 'implicit' ? 'start_tls' : 'implicit';
  return { tls: other, port: PORTS[kind][other] };
};

// ── Whose password goes where ──

/** What a password was entered for: whose it is, on which server, and how well it is protected on the way. */
function door(config: AccountConfig, part: ServerPart): string {
  const { incoming, outgoing, sieve } = config;
  const at = (s: ServerConfig) => JSON.stringify([canonicalHost(s.host), s.port, s.tls, s.username]);
  if (part === 'filters') return sieve ? at(sieve) : '';
  if (part === 'outgoing' && outgoing.protocol === 'smtp') return outgoing.server.username ? at(outgoing.server) : '';
  if ('server' in incoming) return at(incoming.server);
  if (incoming.protocol === 'graph') return 'graph';
  const [url, username] = [incoming.protocol === 'jmap' ? incoming.session_url : incoming.url, incoming.username];
  try { return JSON.stringify([new URL(url).origin, username]); } catch { return JSON.stringify([url, username]); }
}

/**
 * What has to be entered for a change of an account: for `main`, a password or a new sign-in in the browser.
 * It is the rule of the engine, which never sends a stored password to a server that it was not entered for.
 * `own`: a password of its own for sending is entered now, or the one that is there goes on being used.
 */
export function needed(before: { config: AccountConfig; own_smtp_password: boolean }, after: AccountConfig, own: 'new' | 'kept' | 'none'): { main: boolean; sending: boolean } {
  const [is, was] = [after.sign_in, before.config.sign_in];
  const browser = is.type === 'oauth';
  const sameKind = browser || was.type === 'oauth' ? JSON.stringify(is) === JSON.stringify(was) : (is.type === 'api_token') === (was.type === 'api_token');
  const stays = (part: ServerPart) => door(before.config, part) === door(after, part);
  const may = (part: ServerPart) => sameKind && (browser || stays(part));
  const sends = after.outgoing.protocol === 'smtp' && after.outgoing.server.username !== '';
  // A server that had a password of its own has never been given the other one.
  const other = sends && own === 'none' && (before.own_smtp_password ? !(browser && sameKind) : !may('outgoing'));
  return { main: !may('incoming') || (after.sieve !== null && !may('filters')) || other, sending: sends && own === 'kept' && !stays('outgoing') };
}

// ── Which servers these are ──

export function hostOf(url: string): string | null {
  try { return new URL(url).hostname || null; } catch { return null; }
}
/** The name of one of the servers, or `null` where it has none of its own. */
export function serverOf(config: AccountConfig, part: ServerPart): string | null {
  const { incoming, outgoing, sieve } = config;
  if (part === 'filters') return sieve?.host ?? null;
  if (part === 'outgoing' && outgoing.protocol === 'smtp') return outgoing.server.host;
  if ('server' in incoming) return incoming.server.host;
  if (incoming.protocol === 'jmap') return hostOf(incoming.session_url);
  return incoming.protocol === 'ews' ? hostOf(incoming.url) : null;
}
/** Every server the password goes to, each once. */
export const serversOf = (config: AccountConfig): string[] =>
  [...new Set((['incoming', 'outgoing', 'filters'] as const).map((p) => serverOf(config, p)).filter((h) => h !== null))];
