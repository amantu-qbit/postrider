import { expect, it } from 'vitest';
import { providerName, sameProvider } from './provider';

it('calls a service by its name, and one that somebody entered by all of its address', () => {
  expect(providerName({ type: 'microsoft' })).toBe('Microsoft');
  expect(providerName({ type: 'custom', issuer: 'https://login.example.org/' })).toBe('login.example.org');
  expect(providerName({ type: 'custom', issuer: 'https://login.example.org:8443/realms/mail' })).toBe('login.example.org:8443/realms/mail');
  expect(providerName({ type: 'custom', issuer: 'not an address' })).toBe('not an address');
  expect(providerName({ type: 'custom', issuer: ' ' })).toBe('the provider');
});
it('never names something that only looks like the host', () => {
  expect(providerName({ type: 'custom', issuer: 'https://accounts.google.com@evil.example/' })).toBe('evil.example');
});
it('tells two services on one server apart', () => {
  const at = (issuer: string) => ({ type: 'custom', issuer }) as const;
  expect(sameProvider(at('https://login.example/a'), at('https://login.example/b'))).toBe(false);
  expect(sameProvider(at('https://login.example/a'), at('https://login.example/a'))).toBe(true);
  expect(sameProvider({ type: 'google' }, { type: 'google' })).toBe(true);
  expect(sameProvider({ type: 'google' }, at('https://accounts.google.com'))).toBe(false);
});
