import { describe, expect, it } from 'vitest';
import type { OAuthClient } from '$lib/ipc/client';
import { checkClient, entryOf, guideTo, put, toClient } from './clients';

const google = { type: 'google' } as const;
const microsoft = { type: 'microsoft' } as const;
const own = (issuer: string) => ({ type: 'custom', issuer }) as const;
const entry = (id: string, secret = '', issuer = '') => ({ id, secret, issuer });

describe('a registration of one’s own', () => {
  it('is checked for what the provider would have given out', () => {
    expect(checkClient(google, entry(''))).toEqual({ id: 'Enter the client ID.', secret: 'Enter the client secret.' });
    expect(checkClient(google, entry('123.apps.googleusercontent.com', 'x'))).toEqual({});
    expect(checkClient(google, entry('GOCSPX-abc', 'x')).id).toMatch(/googleusercontent/);
    expect(checkClient(microsoft, entry('')).id).toBe('Enter the application (client) ID.');
    expect(checkClient(microsoft, entry('1a2b3c4d-0000-0000-0000-1a2b3c4d5e6f'))).toEqual({});
    expect(checkClient(microsoft, entry('1a2b3c4d')).id).toMatch(/looks like/);
    expect(checkClient(own('https://login.example'), entry('two words')).id).toMatch(/space/);
    expect(checkClient(own('https://login.example'), entry('postrider'))).toEqual({});
  });
  it('needs the address of the service where that is entered, too', () => {
    const issuer = (text: string) => checkClient(own(''), entry('x', '', text), true).issuer;
    expect(issuer('https://login.example/realm')).toBeUndefined();
    for (const wrong of ['', 'login.example', 'http://login.example', 'http://localhost:8080', 'https://robin@login.example', 'https://login.example/?a=1']) expect(issuer(wrong), wrong).toBeDefined();
  });
  it('is kept without the spaces around it, and without a secret where there is none', () => {
    expect(toClient(google, entry(' a ', ' s '))).toEqual({ provider: google, client_id: 'a', client_secret: 's' });
    expect(toClient(microsoft, entry('a', 'pasted by mistake')).client_secret).toBeNull();
    expect(toClient(own(''), entry('a', ' ', ' https://login.example '), true)).toEqual({ provider: own('https://login.example'), client_id: 'a', client_secret: null });
    expect(entryOf(toClient(own(''), entry('a', '', 'https://login.example'), true))).toEqual(entry('a', '', 'https://login.example'));
    expect(entryOf(null)).toEqual(entry(''));
  });
  it('says where the provider has to return to', () => {
    expect(guideTo(microsoft, 'http://localhost').steps.join()).toMatch(/enter http:\/\/localhost/);
    expect(guideTo(microsoft, null).steps[2]).toMatch(/desktop\)”$/);
    expect(guideTo(own('https://login.example/realm'), null).steps).toEqual([expect.stringMatching(/^Ask whoever runs login\.example\/realm for/)]);
  });
});

it('keeps one registration for each service', () => {
  const c = (issuer: string, client_id: string): OAuthClient => ({ provider: own(issuer), client_id, client_secret: null });
  const all = [c('https://a.example', '1'), c('https://b.example', '2')];
  expect(put(all, null, c('https://b.example', '3')).map((x) => x.client_id)).toEqual(['1', '3']);
  expect(put(all, all[0]!, c('https://c.example', '3')).map((x) => x.client_id)).toEqual(['2', '3']);
  expect(put(all, all[1]!, null)).toEqual([all[0]]);
});
