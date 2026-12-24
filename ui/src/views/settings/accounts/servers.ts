// What the servers of an account are, in words.
import type { AccountConfig, ServerConfig, SignIn, TlsMode } from '$lib/ipc/client';
import { providerName } from '$lib/util/provider';
import { protocolNames, serverOf } from '$lib/util/servers';
import { secrets } from '$lib/util/signin';

/** `IMAP at imap.example.com, sending through smtp.example.com` */
export function inWords(config: AccountConfig): string {
  const name = protocolNames[config.incoming.protocol];
  const [host, sending] = [serverOf(config, 'incoming'), serverOf(config, 'outgoing')];
  if (host === null) return name;
  if (config.outgoing.protocol === 'same_as_incoming') return `${name} at ${host}`;
  return sending === host ? `${name} and SMTP at ${host}` : `${name} at ${host}, sending through ${sending}`;
}

const TLS: Record<TlsMode, string> = { implicit: 'encrypted with TLS', start_tls: 'encrypted with STARTTLS', none: 'not encrypted' };
export const serverInWords = (s: ServerConfig): string => `${s.host}, port ${s.port}, ${TLS[s.tls]}`;

export const signInWords = (s: SignIn): string => (s.type === 'oauth' ? `With ${providerName(s.provider)}, in the browser` : `With ${s.type === 'password' ? 'a' : 'an'} ${secrets[s.type]}`);
