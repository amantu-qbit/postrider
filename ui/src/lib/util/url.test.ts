import { describe, expect, it } from 'vitest';
import { completeUrl } from './url';

describe('completeUrl', () => {
  it('adds what people leave out', () => {
    expect(completeUrl('example.org')).toBe('https://example.org');
    expect(completeUrl(' www.example.org/a?b=c#d ')).toBe('https://www.example.org/a?b=c#d');
    expect(completeUrl('example.org:8443/x')).toBe('https://example.org:8443/x');
    expect(completeUrl('ann@example.org')).toBe('mailto:ann@example.org');
  });
  it('leaves complete addresses alone', () => {
    for (const url of ['https://example.org/a%20b', 'http://example.org', 'mailto:ann@example.org?subject=Hi', 'tel:+4930123456']) expect(completeUrl(url)).toBe(url);
    expect(completeUrl('https://example.org/ä')).toBe('https://example.org/%C3%A4');
  });
  it('does not escape twice, and keeps what is escaped in another way', () => {
    for (const url of ['https://x.example/a%2Fb', 'https://x.example/m%E4rz', 'https://x.example/?q=100%25', 'mailto:a@b.example?subject=50%25%20off%2C%20now']) expect(completeUrl(url)).toBe(url);
    expect(completeUrl('mailto:a@b.example?subject=Grüße, 100%')).toBe('mailto:a@b.example?subject=Gr%C3%BC%C3%9Fe,%20100%25');
  });
  it('writes names the way the net does', () => {
    expect(completeUrl('https://müller.example/ä')).toBe('https://xn--mller-kva.example/%C3%A4');
    expect(completeUrl('müller.example')).toBe('https://xn--mller-kva.example');
    expect(completeUrl('http://[::1]:8080/x')).toBe('http://[::1]:8080/x');
    expect(completeUrl('http://192.168.1.1/')).toBe('http://192.168.1.1/');
  });
  it('knows an address with a subject from a page with a user', () => {
    expect(completeUrl('a@b.example?subject=x')).toBe('mailto:a@b.example?subject=x');
    expect(completeUrl('a@b.example/x')).toBe('https://a@b.example/x');
  });
  it('refuses what is no address, or none a mail may carry', () => {
    for (const bad of ['', 'hello', 'two words.org', 'javascript:alert(1)', 'JavaScript://x.org/%0aalert(1)', 'data:text/html,x', 'file:///etc/passwd', 'https://', 'https://?', 'https://.', 'https:example.org', 'http:///x', 'mailto:', 'mailto:?subject=x']) expect(completeUrl(bad), bad).toBeNull();
  });
});
