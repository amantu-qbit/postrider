import type { ProxySettings } from '$lib/ipc/api.gen';
import { describe, expect, it } from 'vitest';
import { problems, split, type ProxyInput } from './proxy';

describe('the address of a proxy', () => {
  it('is taken apart when it comes as one line', () => {
    expect(split('socks5://127.0.0.1:9050')).toEqual({ kind: 'socks5', host: '127.0.0.1', port: '9050' });
    expect(split('socks5h://robin:s%40fe@proxy.example:1080/')).toEqual({ kind: 'socks5', host: 'proxy.example', port: '1080', username: 'robin', password: 's@fe' });
    expect(split(' http://proxy.example:8080 ')).toEqual({ kind: 'http', host: 'proxy.example', port: '8080' });
    expect(split('proxy.example:3128')).toEqual({ host: 'proxy.example', port: '3128' });
    expect(split('[::1]:1080')).toEqual({ host: '::1', port: '1080' });
  });
  it('is left alone while it is only a name', () => {
    for (const s of ['', 'proxy.example', '127.0.0.1', '::1', 'ftp://x:21', 'two words:80']) expect(split(s)).toBe(null);
  });
});

describe('checking it', () => {
  const input = (p: Partial<ProxyInput>): ProxyInput => ({ kind: 'socks5', host: 'proxy.example', port: '1080', username: '', password: '', ...p });
  const stored: ProxySettings = { kind: 'socks5', host: 'proxy.example', port: 1080, username: 'robin', password: null };

  it('finds what cannot work', () => {
    expect(problems(input({}), false, null)).toEqual({});
    expect(Object.keys(problems(input({ host: '', port: '0' }), false, null))).toEqual(['host', 'port']);
    expect(Object.keys(problems(input({ host: 'a b', port: '70000' }), false, null))).toEqual(['host', 'port']);
    expect(Object.keys(problems(input({}), true, null))).toEqual(['username', 'password']);
    expect(Object.keys(problems(input({ kind: 'http', username: 'a:b' }), true, null))).toEqual(['username', 'password']);
  });

  it('keeps the stored password only for the proxy it was entered for', () => {
    expect(problems(input({ username: 'robin' }), true, stored)).toEqual({});
    for (const other of [{ host: 'other.example' }, { port: '1081' }, { kind: 'http' as const }]) expect(problems(input({ username: 'robin', ...other }), true, stored).password).toMatch(/again/);
    // The same one, written in another way.
    expect(problems(input({ username: 'robin', host: ' Proxy.Example ' }), true, stored)).toEqual({});
    expect(problems(input({ username: 'robin', host: 'other.example', password: 'new' }), true, stored)).toEqual({});
  });
});
