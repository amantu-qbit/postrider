import { describe, expect, it } from 'vitest';
import type { AccountConfig } from '$lib/ipc/client';
import { blank, canonicalHost, check, checkIssuer, configWithUsername, fromConfig, fromConfigs, isLoopback, methodFor, needed, otherWay, portHint, serverOf, serversOf, settle, signInKey, signInOf, signIns, toConfig, usernameOf, withAddress, withOneUsername, withProtocol, withTls, withUsername, type Servers } from './servers';

const me = 'robin@okafor.example';
const imap: AccountConfig = {
  incoming: { protocol: 'imap', server: { host: 'imap.okafor.example', port: 993, tls: 'implicit', username: me, auth: 'auto' } },
  outgoing: { protocol: 'smtp', server: { host: 'smtp.okafor.example', port: 465, tls: 'implicit', username: me, auth: 'auto' } },
  sieve: { host: 'imap.okafor.example', port: 4190, tls: 'start_tls', username: me, auth: 'auto' },
  sign_in: { type: 'password' },
};
const pop: AccountConfig = {
  incoming: { protocol: 'pop3', server: { host: 'pop.okafor.example', port: 995, tls: 'implicit', username: 'robin', auth: 'plain' }, keep_days: 7 },
  outgoing: imap.outgoing, sieve: null, sign_in: { type: 'password' },
};
const jmap: AccountConfig = { incoming: { protocol: 'jmap', session_url: 'https://api.okafor.example/session', username: me }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'api_token' } };
const ews: AccountConfig = { incoming: { protocol: 'ews', url: 'https://mail.okafor.example/EWS/Exchange.asmx', username: 'OKAFOR\\robin' }, outgoing: imap.outgoing, sieve: null, sign_in: { type: 'password' } };
const graph: AccountConfig = { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'microsoft' } } };

describe('a configuration as a form', () => {
  it('comes back as it was', () => {
    for (const c of [imap, pop, jmap, ews, graph]) expect(toConfig(fromConfig(c, me)), c.incoming.protocol).toEqual(c);
    const own: AccountConfig = { ...imap, sieve: null, sign_in: { type: 'oauth', provider: { type: 'custom', issuer: 'https://login.okafor.example' } } };
    expect(toConfig(fromConfig(own, me))).toEqual(own);
  });
  it('keeps mail in a drop box forever, for some days, or not at all', () => {
    for (const keep_days of [null, 0, 30]) {
      const c: AccountConfig = { ...pop, incoming: { ...pop.incoming, keep_days } as AccountConfig['incoming'] };
      expect(toConfig(fromConfig(c, me))).toEqual(c);
    }
  });
  it('is valid when it came from discovery, and asks for what is missing when it is empty', () => {
    for (const c of [imap, pop, jmap, ews, graph]) expect(check(fromConfig(c, me)), c.incoming.protocol).toEqual({});
    expect(Object.keys(check(blank(me)))).toEqual(['incoming.host', 'outgoing.host']);
    // Nobody has to sign in to send. Few servers do without, but for those there is no name to enter.
    expect(Object.keys(check(blank()))).toEqual(['incoming.host', 'incoming.username', 'outgoing.host']);
  });
  it('knows what the other candidates say about their protocols', () => {
    const s = fromConfigs([jmap, imap, pop], me);
    expect(s.protocol).toBe('jmap');
    expect(toConfig(withProtocol({ ...s, signIn: { type: 'password' } }, 'imap')).incoming).toEqual(imap.incoming);
    expect(withProtocol(s, 'pop3').pop3.host).toBe('pop.okafor.example');
    expect(s.smtp.host).toBe('smtp.okafor.example');
    expect(fromConfigs([], me)).toEqual(blank(me));
  });
});

describe('defaults', () => {
  it('has the usual port for each kind of encryption', () => {
    const s = blank(me);
    expect([s.imap.port, s.pop3.port, s.smtp.port, s.sieve.port]).toEqual(['993', '995', '465', '4190']);
    expect(withTls('imap', s.imap, 'start_tls').port).toBe('143');
    expect(withTls('pop3', s.pop3, 'start_tls').port).toBe('110');
    expect(withTls('smtp', s.smtp, 'start_tls').port).toBe('587');
    expect(withTls('smtp', withTls('smtp', s.smtp, 'start_tls'), 'implicit').port).toBe('465');
  });
  it('leaves an unusual port alone, and fills an empty one', () => {
    expect(withTls('imap', { ...blank().imap, port: '10143' }, 'start_tls').port).toBe('10143');
    expect(withTls('imap', { ...blank().imap, port: ' ' }, 'start_tls').port).toBe('143');
  });
  it('says when port and encryption are an odd pair, and only then', () => {
    expect(portHint('imap', { ...blank().imap, port: '143' })).toBe('Port 143 usually goes with STARTTLS.');
    expect(portHint('smtp', { ...blank().smtp, tls: 'start_tls', port: '465' })).toBe('Port 465 usually goes with SSL/TLS.');
    expect(portHint('imap', blank().imap)).toBeNull();
    expect(portHint('imap', { ...blank().imap, port: '10993' })).toBeNull();
    expect(portHint('sieve', blank().sieve)).toBeNull();
    expect(portHint('imap', { ...blank().imap, tls: 'none', port: '993' })).toBeNull();
    expect(otherWay('smtp', 'implicit')).toEqual({ tls: 'start_tls', port: 587 });
  });
  it('lets the other user names follow until one is different', () => {
    const s = withUsername(blank(me), 'robin');
    expect([s.smtpUsername, s.sieveUsername]).toEqual(['robin', 'robin']);
    const own = withUsername({ ...s, smtpUsername: 'relay' }, 'r.okafor');
    expect([own.username, own.smtpUsername, own.sieveUsername]).toEqual(['r.okafor', 'relay', 'r.okafor']);
  });
  it('takes a corrected address over as the user name, but not over one that was typed', () => {
    const s = withAddress({ ...blank('robin@okafr.example'), smtpUsername: 'relay' }, 'robin@okafr.example', me);
    expect([s.username, s.smtpUsername, s.sieveUsername]).toEqual([me, 'relay', me]);
    expect(withAddress(blank(), '', me).username).toBe(me);
  });
  it('knows the address in its other forms', () => {
    // WEB.DE and others want only the first part, and the DNS spells a domain in its own way.
    expect(withAddress(withUsername(blank(), 'robn'), 'robn@okafor.example', me).username).toBe('robin');
    expect(withAddress(blank('robn@xn--bcher-kva.example'), 'robn@bücher.example', 'robin@bücher.example').username).toBe('robin@xn--bcher-kva.example');
  });
  it('loses no name while an address is typed anew', () => {
    const s = withUsername(blank(), 'robin');
    expect(withAddress(s, me, 'r').username).toBe('robin');
    expect(withAddress(s, 'r', 'ro').username).toBe('robin');
  });
  it('uses one name for all servers when told so', () => {
    const s = withOneUsername({ ...blank(me), smtpUsername: 'relay' }, 'OKAFOR\\robin');
    expect([s.username, s.smtpUsername, s.sieveUsername]).toEqual(Array(3).fill('OKAFOR\\robin'));
    for (const c of [imap, pop, jmap, ews]) {
      const other = configWithUsername(c, 'rokafor');
      expect(usernameOf(other), c.incoming.protocol).toBe('rokafor');
      expect(JSON.stringify(other)).not.toContain(me);
      // Nothing else is different.
      expect(configWithUsername(other, 'x')).toEqual(configWithUsername(c, 'x'));
    }
    expect(configWithUsername(graph, 'x')).toEqual(graph);
    expect(usernameOf(graph)).toBeNull();
  });
});

describe('changing the protocol', () => {
  const typed: Servers = { ...blank(me), imap: { host: 'mail.okafor.example', port: '143', tls: 'start_tls', auth: 'login' } };
  it('takes the server along, with the port of the new protocol', () => {
    expect(withProtocol(typed, 'pop3').pop3).toEqual({ host: 'mail.okafor.example', port: '110', tls: 'start_tls', auth: 'login' });
    expect(withProtocol(typed, 'jmap').jmap).toBe('https://mail.okafor.example/.well-known/jmap');
    expect(withProtocol(typed, 'ews').ews).toBe('https://mail.okafor.example/EWS/Exchange.asmx');
    expect(withProtocol(withProtocol(typed, 'ews'), 'imap').imap).toEqual(typed.imap);
  });
  it('takes the host of an address along as well', () => {
    expect(withProtocol({ ...blank(me), protocol: 'jmap', jmap: 'https://mail.okafor.example/jmap/session' }, 'imap').imap.host).toBe('mail.okafor.example');
  });
  it('overwrites nothing that was typed there', () => {
    const both = { ...typed, pop3: { ...typed.pop3, host: 'pop.other.example', port: '1995' } };
    expect(withProtocol(both, 'pop3').pop3).toEqual(both.pop3);
  });
  it('does not make up an address from the name of an IMAP server', () => {
    expect(withProtocol({ ...typed, imap: { ...typed.imap, host: 'imap.okafor.example' } }, 'jmap').jmap).toBe('');
  });
  it('keeps the way to sign in for the way back', () => {
    const s: Servers = { ...blank(me), signIn: { type: 'oauth', provider: { type: 'google' } } };
    expect(signInOf(withProtocol(s, 'jmap'))).toEqual({ type: 'password' });
    expect(signInOf(withProtocol(s, 'graph'))).toEqual({ type: 'oauth', provider: { type: 'microsoft' } });
    expect(signInOf(withProtocol(withProtocol(s, 'graph'), 'imap'))).toEqual(s.signIn);
    expect(signInOf({ ...s, signIn: { type: 'app_password' } })).toEqual({ type: 'app_password' });
  });
  it('sends through the same service where that is possible, and through SMTP otherwise', () => {
    const s = { ...typed, smtp: { ...typed.smtp, host: 'smtp.okafor.example' } };
    expect(toConfig(withProtocol(s, 'jmap')).outgoing).toEqual({ protocol: 'same_as_incoming' });
    expect(toConfig({ ...withProtocol(s, 'jmap'), separate: true }).outgoing.protocol).toBe('smtp');
    expect(toConfig({ ...withProtocol(s, 'graph'), separate: true }).outgoing).toEqual({ protocol: 'same_as_incoming' });
    expect(toConfig(withProtocol({ ...withProtocol(s, 'jmap'), separate: false }, 'imap')).outgoing.protocol).toBe('smtp');
  });
  it('has filters on the server where one can be next to it', () => {
    const s = { ...fromConfig(imap, me) };
    expect(toConfig(withProtocol(s, 'ews')).sieve).toBeNull();
    expect(toConfig(withProtocol(withProtocol(s, 'ews'), 'imap')).sieve).toEqual(imap.sieve);
    // The server for filters is next to whatever brings the mail.
    for (const p of ['pop3', 'jmap'] as const) expect(toConfig(withProtocol(s, p)).sieve).toEqual(imap.sieve);
    expect(toConfig({ ...withProtocol(s, 'jmap'), signIn: { type: 'api_token' } }).sieve).toBeNull();
  });
});

describe('what was typed', () => {
  it('is tidied up when the field is left', () => {
    const s = settle({ ...blank(me), imap: { ...blank().imap, host: ' https://Mail.Okafor.Example/webmail ' }, smtp: { ...blank().smtp, host: 'smtp.okafor.example:2465' } });
    expect(s.imap).toMatchObject({ host: 'mail.okafor.example', port: '993' });
    expect(s.smtp).toMatchObject({ host: 'smtp.okafor.example', port: '2465' });
    expect(settle({ ...blank(me), imap: { ...blank().imap, host: '[2001:db8::1]:1993' } }).imap).toMatchObject({ host: '2001:db8::1', port: '1993' });
    expect(settle({ ...blank(me), imap: { ...blank().imap, host: '2001:db8::1' } }).imap).toMatchObject({ host: '2001:db8::1', port: '993' });
  });
  it('leaves no name or password in an address, where it would be stored and could pass for the host', () => {
    const s = settle({ ...blank(me), jmap: 'https://mail.example.com@evil.example/jmap', ews: 'robin:open sesame@mail.example.com/EWS/x', issuer: 'https://robin@login.example.com' });
    expect([s.jmap, s.ews, s.issuer]).toEqual(['https://evil.example/jmap', 'https://mail.example.com/EWS/x', 'https://login.example.com']);
    expect(settle({ ...blank(me), issuer: 'login.example.com/@realm' }).issuer).toBe('https://login.example.com/@realm');
  });
  it('completes the address of a service', () => {
    expect(settle({ ...blank(me), jmap: 'mail.okafor.example' }).jmap).toBe('https://mail.okafor.example/.well-known/jmap');
    expect(settle({ ...blank(me), ews: 'https://mail.okafor.example' }).ews).toBe('https://mail.okafor.example/EWS/Exchange.asmx');
    expect(settle({ ...blank(me), jmap: 'https://mail.okafor.example/jmap/session' }).jmap).toBe('https://mail.okafor.example/jmap/session');
    expect(settle({ ...blank(me), issuer: 'login.okafor.example' }).issuer).toBe('https://login.okafor.example');
  });
  it('suggests the server for sending, and overwrites none', () => {
    expect(settle({ ...blank(me), imap: { ...blank().imap, host: 'imap.okafor.example' } }).smtp.host).toBe('smtp.okafor.example');
    expect(settle({ ...blank(me), imap: { ...blank().imap, host: 'mx1.okafor.example' } }).smtp.host).toBe('mx1.okafor.example');
    expect(settle({ ...blank(me), imap: { ...blank().imap, host: 'imap.okafor.example' }, smtp: { ...blank().smtp, host: 'relay.example' } }).smtp.host).toBe('relay.example');
  });
});

describe('check', () => {
  const ok = fromConfig(imap, me);
  it('allows no encryption only with a server on this computer', () => {
    expect(check({ ...ok, imap: { ...ok.imap, tls: 'none' } })['incoming.tls']).toMatch(/on this computer/);
    for (const host of ['localhost', '127.0.0.1', '127.3.2.1', '::1', 'LOCALHOST', 'bridge.localhost']) {
      expect(isLoopback(host), host).toBe(true);
      expect(check({ ...ok, imap: { ...ok.imap, tls: 'none', host } }), host).toEqual({});
    }
    for (const host of ['localhost.example', '127.0.0.1.example', '128.0.0.1', '192.168.1.4', '', 'xlocalhost']) expect(isLoopback(host), host).toBe(false);
  });
  it('wants https, except on this computer', () => {
    expect(check({ ...blank(me), protocol: 'jmap', jmap: 'http://mail.okafor.example/jmap' })['incoming.url']).toMatch(/https/);
    expect(check({ ...blank(me), protocol: 'jmap', jmap: 'http://localhost:8080/jmap' })).toEqual({});
    expect(check({ ...blank(me), protocol: 'jmap', jmap: 'javascript:alert(1)' })['incoming.url']).toMatch(/https/);
    expect(check({ ...blank(me), protocol: 'ews', ews: 'nonsense' })['incoming.url']).toMatch(/not an address/);
    expect(check({ ...blank(me), protocol: 'ews' })['incoming.url']).toMatch(/Enter the address/);
  });
  it('lets a token say whose it is, and nobody sign in to send', () => {
    const s = fromConfig(jmap, '');
    expect(check({ ...s, username: '' })).toEqual({});
    expect(check({ ...s, username: '', signIn: { type: 'password' } })['incoming.username']).toBeTruthy();
    expect(check({ ...ok, smtpUsername: ' ' })).toEqual({});
    expect(check({ ...ok, sieveUsername: '' })['filters.username']).toBeTruthy();
    expect(toConfig({ ...ok, smtpUsername: ' ' }).outgoing).toMatchObject({ server: { username: '' } });
  });
  it('wants nothing but a safe address for a sign-in service', () => {
    for (const good of ['https://login.example.com', ' https://login.example.com:8443/realms/mail ']) expect(checkIssuer(good), good).toBeNull();
    for (const bad of ['', 'login.example.com', 'http://localhost:8080', 'https://robin@login.example.com', 'https://login.example.com/?realm=mail', 'https://login.example.com/#mail']) expect(checkIssuer(bad), bad).toBeTruthy();
  });
  it('takes no name or password within an address', () => {
    expect(check({ ...blank(me), protocol: 'jmap', jmap: 'https://robin:secret@mail.okafor.example/jmap' })['incoming.url']).toMatch(/do not belong/);
  });
  it('knows names of servers from other things', () => {
    const host = (h: string) => check({ ...ok, imap: { ...ok.imap, host: h } })['incoming.host'];
    for (const h of ['mail', 'mail.okafor.example', 'mail-1.okafor.example', 'bücher.example', '192.168.1.4', '2001:db8::1', 'my_nas']) expect(host(h), h).toBeUndefined();
    for (const h of ['', 'robin@okafor.example', 'mail okafor', '-mail.example', 'mail..example', 'a:b', 'a.example;rm']) expect(host(h), h).toBeTruthy();
  });
  it('knows ports and days', () => {
    const port = (p: string) => check({ ...ok, imap: { ...ok.imap, port: p } })['incoming.port'];
    for (const p of ['1', '993', ' 143 ', '65535']) expect(port(p), p).toBeUndefined();
    for (const p of ['', '0', '65536', '99x', '-1', '9.3', '1e3']) expect(port(p), p).toBeTruthy();
    expect(check({ ...fromConfig(pop, me), days: '0' })['incoming.days']).toBeTruthy();
    expect(check({ ...fromConfig(pop, me), days: '0', keep: 'not' })).toEqual({});
  });
  it('looks only at what is used', () => {
    expect(check({ ...ok, protocol: 'graph', smtp: { ...ok.smtp, host: '' } })).toEqual({});
    expect(check({ ...ok, sieve: { ...ok.sieve, host: '' } })['filters.host']).toBeTruthy();
    expect(check({ ...ok, filters: false, sieve: { ...ok.sieve, host: '' } })).toEqual({});
    const own: Servers = { ...ok, signIn: { type: 'oauth', provider: { type: 'custom', issuer: '' } } };
    expect(check(own).issuer).toBeTruthy();
    expect(check({ ...own, issuer: 'https://login.okafor.example' })).toEqual({});
  });
});

it('offers only the ways to sign in that work', () => {
  const ways = (p: keyof typeof signIns) => signIns[p].map(signInKey).join(' ');
  // Yahoo lets no program like this one in, and Microsoft gives no permission for Exchange any more.
  expect([ways('imap'), ways('pop3'), ways('jmap'), ways('graph'), ways('ews')]).toEqual(['password google microsoft fastmail custom', 'password google microsoft fastmail custom', 'password api_token fastmail custom', 'microsoft', 'password']);
});

describe('what has to be entered again', () => {
  const ask = (after: AccountConfig, own: Parameters<typeof needed>[2] = 'none', before = { config: imap, own_smtp_password: false }) => {
    const n = needed(before, after, own);
    return [n.main && 'main', n.sending && 'sending'].filter(Boolean).join(' ');
  };
  const at = (part: 'incoming' | 'outgoing' | 'sieve', change: object): AccountConfig => {
    const c = structuredClone(imap);
    Object.assign(part === 'sieve' ? c.sieve! : (c[part] as { server: object }).server, change);
    return c;
  };
  const own = { config: imap, own_smtp_password: true };

  it('is nothing if the password stays where it was entered for', () => {
    expect(ask(imap)).toBe('');
    expect(ask(at('incoming', { host: 'IMAP.okafor.example.', auth: 'plain' }))).toBe('');
    expect(ask({ ...imap, sieve: null })).toBe('');
    expect(ask({ ...imap, sign_in: { type: 'app_password' } })).toBe('');
    expect(ask(at('outgoing', { username: '' }))).toBe('');
    expect(ask({ ...pop, incoming: { ...pop.incoming, keep_days: 30 } as AccountConfig['incoming'] }, 'none', { config: pop, own_smtp_password: false })).toBe('');
  });
  it('is the password for every other server, user, port or kind of encryption', () => {
    for (const part of ['incoming', 'outgoing', 'sieve'] as const) {
      for (const change of [{ host: 'mail.elsewhere.example' }, { port: 143 }, { tls: part === 'sieve' ? 'implicit' : 'start_tls' }, { username: 'dana' }]) expect(ask(at(part, change)), `${part} ${JSON.stringify(change)}`).toBe('main');
    }
    expect(ask({ ...jmap, incoming: { protocol: 'jmap', session_url: 'https://api.okafor.example/other', username: me } }, 'none', { config: jmap, own_smtp_password: false })).toBe('');
    expect(ask({ ...jmap, incoming: { protocol: 'jmap', session_url: 'https://api.elsewhere.example/session', username: me } }, 'none', { config: jmap, own_smtp_password: false })).toBe('main');
  });
  it('depends on whether sending has a password of its own', () => {
    expect(ask(imap, 'kept', own)).toBe('');
    // The other one was never given to that server.
    expect(ask(imap, 'none', own)).toBe('main');
    expect(ask(at('outgoing', { port: 587 }), 'kept', own)).toBe('sending');
    expect(ask(at('outgoing', { port: 587 }), 'new', own)).toBe('');
    expect(ask(at('outgoing', { port: 587 }), 'new')).toBe('');
    expect(ask(at('incoming', { port: 143 }), 'kept', own)).toBe('main');
    expect(ask(at('outgoing', { username: '' }), 'none', own)).toBe('');
  });
  it('is a new sign-in for another kind of secret or another provider, and nothing for the same one', () => {
    const google: AccountConfig = { ...imap, sign_in: { type: 'oauth', provider: { type: 'google' } } };
    const with_google = { config: google, own_smtp_password: false };
    expect(ask(google)).toBe('main');
    expect(ask(imap, 'none', with_google)).toBe('main');
    expect(ask({ ...google, sign_in: { type: 'oauth', provider: { type: 'fastmail' } } }, 'none', with_google)).toBe('main');
    expect(ask({ ...imap, sign_in: { type: 'api_token' } })).toBe('main');
    // The engine asks the permission itself whether it is good for another server.
    expect(ask({ ...at('incoming', { port: 143 }), sign_in: google.sign_in }, 'none', with_google)).toBe('');
  });
});

it('spells the same host always the same', () => {
  for (const h of ['mail.bücher.example', 'MAIL.Bücher.Example.', ' mail.xn--bcher-kva.example']) expect(canonicalHost(h), h).toBe('mail.xn--bcher-kva.example');
  expect(canonicalHost('[2001:DB8::1]')).toBe('2001:db8::1');
  expect(canonicalHost('no host')).toBe('no host');
});

it('drops a mechanism that does not fit the credential', () => {
  expect(methodFor({ type: 'oauth', provider: { type: 'google' } }, 'plain')).toBe('auto');
  expect(methodFor({ type: 'oauth', provider: { type: 'google' } }, 'o_auth2')).toBe('o_auth2');
  expect(methodFor({ type: 'password' }, 'o_auth2')).toBe('auto');
  expect(methodFor({ type: 'password' }, 'scram_sha256')).toBe('scram_sha256');
});

it('names the servers', () => {
  expect(serversOf(imap)).toEqual(['imap.okafor.example', 'smtp.okafor.example']);
  expect(serversOf(ews)).toEqual(['mail.okafor.example', 'smtp.okafor.example']);
  expect(serversOf(graph)).toEqual([]);
  expect(serverOf(jmap, 'outgoing')).toBe('api.okafor.example');
  expect(serverOf(imap, 'filters')).toBe('imap.okafor.example');
});
