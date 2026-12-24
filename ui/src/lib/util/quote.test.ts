import { describe, expect, it } from 'vitest';
import { textToHtml } from './plaintext';
import { holdsQuote, shownQuote } from './quote';

describe('the original message, as it is shown', () => {
  it('has links that lead nowhere by themselves', () => {
    const q = shownQuote(7, '<div class="gmail_attr">Ann wrote:</div><blockquote><a href="https://x.example/a?b&amp;c">here</a> and <a href="mailto:b@x.example">b</a></blockquote>');
    expect(q.links).toEqual([{ url: 'https://x.example/a?b&c', text: 'here' }, { url: 'mailto:b@x.example', text: 'b' }]);
    expect(q.html).not.toMatch(/href="(?:https|mailto)/);
    expect(q.html).toContain(`href="pr-link:${q.id}/1"`);
  });
  it('has maps that lead nowhere by themselves either', () => {
    const q = shownQuote(7, '<map name="m"><area href="https://x.example/a" alt="Shop"></map>');
    expect(q.links).toEqual([{ url: 'https://x.example/a', text: 'Shop' }]);
    expect(q.html).not.toContain('href="https');
  });
  it('follows the theme unless it brings its own colours', () => {
    expect(shownQuote(1, '<blockquote><p>Hi</p></blockquote>').plain).toBe(true);
    expect(shownQuote(1, '<table bgcolor="#fff"><tr><td>Hi</td></tr></table>').plain).toBe(false);
    expect(shownQuote(1, '<p style="color: red">Hi</p>').plain).toBe(false);
  });
});

it('is found in a text it was moved into, with formatting and without', () => {
  for (const h of ['<div>Yes</div><div class="gmail_quote"><blockquote>Hi</blockquote></div>', '<div class="pr-quote gmail_quote" dir="auto">Hi</div>', textToHtml('Yes\n\nAnn wrote:\n> Hi'), textToHtml('>> Hi')]) expect(holdsQuote(h), h).toBe(true);
  for (const h of ['<div>Yes</div>', '<div>a &gt; b</div>', '<div class="gmail_attr">x</div>', '<div>class="gmail_quote"</div>', '<blockquote>my own</blockquote>', textToHtml('-> next')]) expect(holdsQuote(h), h).toBe(false);
});
