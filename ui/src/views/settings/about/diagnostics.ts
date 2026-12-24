// How the app is doing, in words for its user, and as text for whoever is asked for help. That text goes
// to strangers, so it never says who uses the app, with whom, or where the mail is: accounts are
// numbered, and what the engine or a server wrote freely is left out or reduced to known names.
import type { Account, AccountDiagnostics, Diagnostics, ProviderCaps, ServerConfig, SyncStatus } from '$lib/ipc/client';
import { ago, fileSize, plural } from '$lib/util/format';
import { sentence } from '$lib/util/rule';
import { protocolNames } from '$lib/util/servers';

/** `3 hours`; exact enough for how long something has been running. */
export function duration(seconds: number): string {
  if (seconds < 90) return plural(Math.round(seconds), 'second');
  if (seconds < 90 * 60) return plural(Math.round(seconds / 60), 'minute');
  return seconds < 48 * 3600 ? plural(Math.round(seconds / 3600), 'hour') : plural(Math.round(seconds / 86_400), 'day');
}

const words: readonly [keyof Omit<ProviderCaps, 'features' | 'push' | 'drop_box'>, string][] = [
  ['keywords', 'labels'], ['multi_mailbox', 'several labels on a message'], ['create_mailboxes', 'new folders'], ['server_search', 'search on the server'], ['server_threads', 'conversations made by the server'],
  ['submission', 'sending'], ['auto_saves_sent', 'filing sent mail'], ['vacation', 'automatic replies'], ['quota', 'space used'],
];
/** What the server offers, for people. */
export const abilities = (caps: ProviderCaps): string => sentence(words.filter(([key]) => caps[key]).map(([, text]) => text));

/** `encrypted with TLS 1.3`, which is all that most people can make something of. */
function encryption(tls: string): string {
  const [, version] = /\bTLS(?:v| )?(1[._]\d)\b/.exec(tls) ?? [];
  return version ? `encrypted with TLS ${version.replace('_', '.')}` : 'encrypted';
}
/** `TLS 1.3, TLS_AES_128_GCM_SHA256` out of whatever the engine says, which could name the server. */
export const tlsOnly = (text: string): string => text.match(/\bTLS(?:v| )?1[._]\d\b|\bTLS\d*_[A-Z0-9_]+|\b(?:X25519|secp\d{3}r1)(?:MLKEM\d+)?\b/g)?.join(', ') ?? 'encrypted';
/** Names of protocol features, without those that contain an address. */
export const namesOnly = (features: readonly string[]): string[] => features.filter((f) => /^[A-Za-z][\w:+=/-]{0,60}$/.test(f) && !f.includes('//'));

/** The only case in which a connection is not encrypted. Without anything about encryption there simply is no connection at the moment: with some protocols, one is only opened when there is something to ask. */
const bare = (account: Account | undefined): boolean => account !== undefined && 'server' in account.config.incoming && account.config.incoming.server.tls === 'none';

export interface Known { d: AccountDiagnostics; account: Account | undefined; status: SyncStatus | undefined }

export function connection({ d, account }: Pick<Known, 'd' | 'account'>): string {
  const name = account ? protocolNames[account.config.incoming.protocol] : d.protocol;
  if (account && !account.enabled) return `${name}. Switched off`;
  if (!d.connected) return `${name}. Not connected`;
  return `${name}. ${d.tls ? `Connected, ${encryption(d.tls)}` : bare(account) ? 'Connected, not encrypted' : 'Can be reached, no connection is open at the moment'}`;
}

/** `imap 993 implicit, smtp 587 start_tls, password` */
function setup({ incoming, outgoing, sieve, sign_in }: Account['config']): string {
  const server = (name: string, s: ServerConfig | null) => (s ? [`${name} ${s.port} ${s.tls}`] : []);
  return [...('server' in incoming ? server(incoming.protocol, incoming.server) : [incoming.protocol]), ...('server' in outgoing ? server('smtp', outgoing.server) : []), ...server('sieve', sieve), sign_in.type].join(', ');
}

const system = { linux: 'Linux', macos: 'macOS', windows: 'Windows', web: 'the web' } as const;
export type System = keyof typeof system;
export const systemName = (s: System): string => system[s];

/** What “Copy” copies. */
export function report(d: Diagnostics, accounts: readonly Known[], on: System, agent: string, now = Date.now()): string {
  const lines = [
    `Postrider ${d.version} on ${systemName(on)}, running for ${duration(d.uptime_secs)}`,
    agent,
    `Memory ${fileSize(d.memory_bytes)} without the window, database ${fileSize(d.database_bytes)}, files ${fileSize(d.files_bytes)}`,
    `${plural(d.messages, 'message')} in ${plural(d.threads, 'conversation')}, ${plural(d.queued_operations, 'change')} waiting`,
    // The engine writes these for whoever repairs it, without a word about the mail.
    ...(d.problems.length ? ['Found by the check after an unexpected end:', ...d.problems.map((p) => `  ${p}`)] : []),
  ];
  for (const [i, { d: a, account, status }] of accounts.entries()) {
    const state = account && !account.enabled ? 'switched off' : a.connected ? `connected, ${a.push ? 'push' : 'polling'}, ${a.tls ? tlsOnly(a.tls) : bare(account) ? 'not encrypted' : 'none open'}` : 'not connected';
    const caps = Object.entries(a.caps).filter(([, on]) => on === true).map(([name]) => name);
    const error = status?.error ?? a.last_error;
    lines.push(
      '', `Account ${i + 1}: ${account ? protocolNames[account.config.incoming.protocol] : 'unknown'}, ${state}`,
      ...(account ? [`  Setup: ${setup(account.config)}`] : []),
      `  Server: ${caps.join(', ') || 'nothing special'}`,
      `  Features: ${namesOnly(a.caps.features).join(', ') || 'none'}`,
      `  Last complete check: ${a.last_sync === null ? 'never' : ago(a.last_sync, now) || 'more than two weeks ago'}`,
      ...(error ? [`  Problem: ${error.kind}${error.server ? `, ${error.server} server` : ''}`] : []),
    );
  }
  return lines.join('\n');
}
