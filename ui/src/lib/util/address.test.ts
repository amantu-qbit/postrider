import { describe, expect, it } from 'vitest';
import { domainOf, isAddress, isShort, meantDomain, nameFrom, readAddress, sameAddress } from './address';

describe('readAddress', () => {
  it('takes what people type and paste', () => {
    expect(readAddress(' robin@okafor.example ')).toBe('robin@okafor.example');
    expect(readAddress('Robin Okafor <robin@okafor.example>')).toBe('robin@okafor.example');
    expect(readAddress('"Okafor, Robin" <robin@okafor.example> ')).toBe('robin@okafor.example');
    expect(readAddress('mailto:robin@okafor.example')).toBe('robin@okafor.example');
    expect(readAddress('robin@localhost')).toBe('robin@localhost');
  });
  it('takes a name without an ending, as at home or in an office, but knows that it is unusual', () => {
    expect(readAddress('robin@nas')).toBe('robin@nas');
    expect(isShort('robin@nas')).toBe(true);
    for (const e of ['robin@localhost', 'robin@okafor.example', 'robin.okafor@tidewater.example']) expect(isShort(e), e).toBe(false);
  });
  it('is not the test for a whole address, which allows nothing around it', () => {
    expect(['a@x', 'a@x.example'].every(isAddress)).toBe(true);
    expect(['', 'a', 'a@', '@x.example', '<a@x.example>', 'a@x..example', 'a@.example', 'a@x.example.', 'a b@x.example', 'a@x.example,'].filter(isAddress)).toEqual([]);
  });
  it('leaves the local part alone and lower-cases the domain', () => {
    expect(readAddress('Robin.O+mail@Okafor.Example')).toBe('Robin.O+mail@okafor.example');
    expect(readAddress('robin@Bücher.example')).toBe('robin@bücher.example');
    expect(readAddress('robin@okafor.example.')).toBe('robin@okafor.example');
  });
  it('refuses what is no address, or not a complete one', () => {
    for (const t of ['', 'robin', 'robin@', '@okafor.example', 'robin@okafor..example', 'robin@.example', 'robin@a@b.example', 'a@b.example, c@d.example', 'https://okafor.example/@robin']) {
      expect(readAddress(t), t).toBeNull();
    }
  });
});

describe('meantDomain', () => {
  it('sees a slip in a well-known domain', () => {
    for (const d of ['gmial.com', 'gmai.com', 'gmaill.com', 'gnail.com', 'gmail.con', 'gmail.co', 'GMIAL.com']) expect(meantDomain(d), d).toBe('gmail.com');
    expect(meantDomain('outlok.com')).toBe('outlook.com');
    expect(meantDomain('hotmial.com')).toBe('hotmail.com');
  });
  it('sees that the ending is missing', () => {
    expect(meantDomain('gmail')).toBe('gmail.com');
    expect(meantDomain('Outlook')).toBe('outlook.com');
    expect(meantDomain('nas')).toBeNull();
  });
  it('does not doubt domains that exist, or that are something else', () => {
    for (const d of ['gmail.com', 'googlemail.com', 'mail.com', 'ymail.com', 'yahoo.fr', 'hotmail.co.uk', 'okafor.example', 'fastmail.fm', 'me.com', '']) expect(meantDomain(d), d).toBeNull();
  });
});

describe('nameFrom', () => {
  it('reads a name where the address has one', () => {
    expect(nameFrom('robin.okafor@tidewater.example')).toBe('Robin Okafor');
    expect(nameFrom('ANNA_MARIA.weiss2@x.example')).toBe('Anna Maria Weiss');
    expect(nameFrom('j.müller+news@x.example')).toBe('J Müller');
  });
  it('does not guess at a single word, or at codes', () => {
    for (const e of ['rokafor@x.example', 'info@x.example', 'a.b@x.example', '4711.0815@x.example', 'x1y.z2@x.example', 'no-address']) expect(nameFrom(e), e).toBe('');
  });
});

it('compares addresses without regard to case', () => {
  expect(sameAddress('Robin@Okafor.example ', 'robin@okafor.example')).toBe(true);
  expect(sameAddress('robin@okafor.example', 'robin@okafor.test')).toBe(false);
  expect(domainOf('Robin@Okafor.Example')).toBe('okafor.example');
});
