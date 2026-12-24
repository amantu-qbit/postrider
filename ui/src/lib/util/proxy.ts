// The address of a proxy as people have it: in separate fields, or as one line from a manual.
import { t } from '$lib/i18n/i18n.svelte';
import type { ProxyKind, ProxySettings } from '$lib/ipc/api.gen';

export interface ProxyInput { kind: ProxyKind; host: string; port: string; username: string; password: string }
export type ProxyErrors = Partial<Record<'host' | 'port' | 'username' | 'password', string>>;

/** `socks5://127.0.0.1:9050`, `proxy.example.com:8080`: everything that is in it. `null` if it is only a name. */
export function split(text: string): Partial<ProxyInput> | null {
  const m = /^(?:([a-z][a-z0-9]*):\/\/)?(?:([^\s:@/]*)(?::([^\s@/]*))?@)?(\[[0-9a-f:.]+\]|[^\s:/@]+)(?::(\d{1,5}))?\/?$/i.exec(text.trim());
  if (!m || (m[1] === undefined && m[5] === undefined && m[2] === undefined)) return null;
  const scheme = m[1]?.toLowerCase();
  const kind = scheme === undefined ? undefined : /^socks/.test(scheme) ? 'socks5' : /^https?$/.test(scheme) ? 'http' : null;
  if (kind === null) return null;
  const decode = (s: string) => { try { return decodeURIComponent(s); } catch { return s; } };
  return {
    host: m[4]!.replace(/^\[|\]$/g, ''), ...(kind && { kind }), ...(m[5] && { port: m[5] }), ...(m[2] && { username: decode(m[2]) }), ...(m[3] && { password: decode(m[3]) }),
  };
}

const bytes = (s: string) => new TextEncoder().encode(s).length;

/** The stored password goes on being used. It must not be sent to a proxy that it was not entered for. */
export const keepsPassword = (p: ProxyInput, before: ProxySettings | null): boolean =>
  before !== null && before.username !== null && before.kind === p.kind && before.host.toLowerCase() === p.host.trim().toLowerCase() && before.port === Number(p.port);

export function problems(p: ProxyInput, login: boolean, before: ProxySettings | null): ProxyErrors {
  const out: ProxyErrors = {};
  const host = p.host.trim();
  if (host === '') out.host = t('connection.enterTheNameOrAddressOf');
  else if (!/^[\p{L}\p{N}._-]+$|^[0-9a-f:.]+$/iu.test(host)) out.host = t('connection.thisIsNotANameOr');
  const port = Number(p.port);
  if (!/^\d+$/.test(p.port.trim()) || port < 1 || port > 65_535) out.port = t('connection.aNumberFrom1To65535');
  if (!login) return out;
  if (p.username === '') out.username = t('connection.enterTheUserName');
  else if (p.kind === 'http' && p.username.includes(':')) out.username = t('connection.itCannotContainAColon');
  else if (p.kind === 'socks5' && bytes(p.username) > 255) out.username = t('connection.itIsTooLongForSocks5');
  if (p.password === '' && !keepsPassword(p, before)) out.password = before?.username ? t('connection.enterItAgainThePresentOne') : t('connection.enterThePassword');
  else if (p.kind === 'socks5' && bytes(p.password) > 255) out.password = t('connection.itIsTooLongForSocks5');
  return out;
}

export const inWords = (p: ProxySettings): string => {
  const parts = { kind: p.kind === 'socks5' ? 'SOCKS5' : 'HTTP', host: p.host, port: String(p.port) };
  return p.username ? t('connection.kindHostPortPortAsName', { ...parts, name: p.username }) : t('connection.kindHostPortPort', parts);
};
