import { describe, expect, it } from 'vitest';
import { findSignature, isBlank, ownText, sameSignature } from './signature';

describe('sameSignature', () => {
  const original = '<p>Robin <strong>Okafor</strong><br>Tidewater</p><p><a href="https://x.example/">x.example</a></p>';
  it('does not mind how the editor writes it', () => {
    expect(sameSignature(original, '<div dir="auto">Robin <b>Okafor</b></div>\n<div>Tidewater</div><div><br></div><div><a href="https://x.example/">x.example</a><br></div>')).toBe(true);
    expect(sameSignature('', '<div><br></div>')).toBe(true);
  });
  it('notices what the user changed', () => {
    for (const changed of ['<p>Robin <strong>Okafor</strong><br>Tidewater, second floor</p><p><a href="https://x.example/">x.example</a></p>', original.replace('strong>', 'span>'), original.replace('https://x.example/', 'https://y.example/'), `${original}<img src="cid:a">`]) expect(sameSignature(original, changed), changed).toBe(false);
  });
});
it('knows a message without words', () => {
  expect(isBlank('<div dir="auto"><br></div><div class="pr-signature"><p>Robin</p></div><div class="gmail_quote">Ann wrote</div>')).toBe(true);
  for (const h of ['<div>a</div>', '<img src="cid:a">', '<ul><li><br></li></ul>']) expect(isBlank(h), h).toBe(false);
});
it('takes the signature out for templates', () => {
  expect(ownText('<div>a</div><div class="pr-signature">Robin</div><div class="gmail_quote">Ann wrote</div>')).toBe('<div>a</div>');
});
describe('findSignature', () => {
  const SIGNED = 'Robin Okafor\nTidewater\n+44 20 5550 1234';
  /** What is left of a text, with a mark where the signature was. */
  const without = (text: string, signature = SIGNED) => { const at = findSignature(text, signature); return at && `${text.slice(0, at[0])}#${text.slice(at[1])}`; };
  it('finds one with changes', () => {
    expect(without('Hello\n\nRobin Okafor\nTidewater, Harbour Office\n+44 20 5550 1234')).toBe('Hello\n\n#');
    expect(without('Hello\n\nRobin Okafor\nHead of Charts\nTidewater')).toBe('Hello\n\n#');
    expect(without('Robin Okafor\nTidewater')).toBe('#');
  });
  it('leaves what was written around it', () => {
    expect(without('Thanks,\nRobin Okafor\n\nRobin Okafor\nTidewater')).toBe('Thanks,\nRobin Okafor\n\n#');
    expect(without('Hello\n\nRobin Okafor\nTidewater\n\nPS: the pontoon is closed')).toBe('Hello\n\n#\n\nPS: the pontoon is closed');
    expect(without('Hello\n\nRobin\n\nTidewater Ltd', 'Robin\n\nTidewater')).toBe('Hello\n\n#');
  });
  it('says so if there is too little left of it', () => {
    for (const text of ['Hello', '', 'Tidewater is closed today.\nSee you', 'Hello\n\nR.']) expect(findSignature(text, SIGNED), text).toBeNull();
    expect(findSignature('Hello', '')).toBeNull();
  });
});
