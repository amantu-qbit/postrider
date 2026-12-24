import { describe, expect, it } from 'vitest';
import { linkTarget } from './link';

describe('linkTarget', () => {
  it('completes what people type', () => {
    expect(linkTarget('example.com')).toBe('https://example.com/');
    expect(linkTarget(' www.example.com/a?b=c#d ')).toBe('https://www.example.com/a?b=c#d');
    expect(linkTarget('example.com:8080/x')).toBe('https://example.com:8080/x');
    expect(linkTarget('robin@example.com')).toBe('mailto:robin@example.com');
  });
  it('keeps complete addresses', () => {
    for (const url of ['https://example.com/', 'http://example.com/a', 'mailto:a@example.com?subject=Hi', 'tel:+441234']) expect(linkTarget(url)).toBe(url);
  });
  it('refuses everything else', () => {
    for (const bad of ['', 'hello', 'two words.com', 'javascript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'vbscript:x', 'https://', 'mailto:', 'ftp://example.com/', 'localhost']) expect(linkTarget(bad), bad).toBeNull();
  });
});
