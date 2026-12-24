// What the servers of an account are, in words.
import { t } from '$lib/i18n/i18n.svelte';
import type { AccountConfig, ServerConfig, SignIn, TlsMode } from '$lib/ipc/client';
import { providerName } from '$lib/util/provider';
import { protocolNames, serverOf } from '$lib/util/servers';

/** `IMAP at imap.example.com, sending through smtp.example.com` */
export function inWords(config: AccountConfig): string {
  const name = protocolNames[config.incoming.protocol];
  const [host, sending] = [serverOf(config, 'incoming'), serverOf(config, 'outgoing')];
  if (host === null) return name;
  if (config.outgoing.protocol === 'same_as_incoming') return t('accounts.nameAtHost', { name, host });
  return sending === host ? t('accounts.nameAndSmtpAtHost', { name, host }) : t('accounts.nameAtHostSendingThroughSending', { name, host, sending });
}

const TLS: Record<TlsMode, string> = { get implicit() { return t('accounts.encryptedWithTls'); }, get start_tls() { return t('accounts.encryptedWithStarttls'); }, get none() { return t('accounts.notEncrypted'); } };
export const serverInWords = (s: ServerConfig): string => t('accounts.hostPortPortEncryption', { host: s.host, port: String(s.port), encryption: TLS[s.tls] });

export const signInWords = (s: SignIn): string => (s.type === 'oauth' ? t('accounts.withNameInTheBrowser', { name: providerName(s.provider) }) : { password: t('accounts.withAPassword'), app_password: t('accounts.withAnAppPassword'), api_token: t('accounts.withAnApiToken') }[s.type]);
