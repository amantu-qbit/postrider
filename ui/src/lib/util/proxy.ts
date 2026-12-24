// The address of a proxy as people have it: in separate fields, or as one line from a manual.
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
  if (host === '') out.host = 'Enter the name or address of the proxy.';
  else if (!/^[\p{L}\p{N}._-]+$|^[0-9a-f:.]+$/iu.test(host)) out.host = 'This is not a name or address.';
  const port = Number(p.port);
  if (!/^\d+$/.test(p.port.trim()) || port < 1 || port > 65_535) out.port = 'A number from 1 to 65535.';
  if (!login) return out;
  if (p.username === '') out.username = 'Enter the user name.';
  else if (p.kind === 'http' && p.username.includes(':')) out.username = 'It cannot contain a colon.';
  else if (p.kind === 'socks5' && bytes(p.username) > 255) out.username = 'It is too long for SOCKS5.';
  if (p.password === '' && !keepsPassword(p, before)) out.password = before?.username ? 'Enter it again: the present one was meant for another proxy.' : 'Enter the password.';
  else if (p.kind === 'socks5' && bytes(p.password) > 255) out.password = 'It is too long for SOCKS5.';
  return out;
}

export const inWords = (p: ProxySettings): string => `${p.kind === 'socks5' ? 'SOCKS5' : 'HTTP'}, ${p.host}, port ${p.port}${p.username ? `, as ${p.username}` : ''}`;
