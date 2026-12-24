import { expect, it } from 'vitest';
import { realSubject, titled, topic } from './subject';

const m = (subject: string, inner: string | null = null) => ({ subject, inner });

it('is the one inside the encryption', () => {
  expect(realSubject('...', [m('...', 'Where the deed is kept')])).toBe('Where the deed is kept');
  expect(realSubject('Hello', [m('Hello', 'Where the deed is kept')])).toBe('Where the deed is kept');
});
it('comes without "Re:" from an answer, if the first message has not been read yet', () => {
  expect(realSubject('...', [m('...'), m('Re: ...', 'Re: Where the deed is kept')])).toBe('Where the deed is kept');
  expect(realSubject('...', [m('AW: ...', 'Where the deed is kept')])).toBe('Where the deed is kept');
});
it('is not that of an encrypted answer to an open question', () => {
  expect(realSubject('Contract', [m('Contract'), m('...', 'Re: something else')])).toBe('Contract');
});
it('is the outer one where there is no other', () => {
  expect(realSubject('Saturday?', [m('Saturday?'), m('Re: Saturday?')])).toBe('Saturday?');
  expect(realSubject('', [])).toBe('');
});
it('is named if there is nothing to see', () => {
  for (const nothing of ['', '  ', '\u200b', '\u00a0\u2060', '\u3164', '\u2800\u2800', '\u202e', '\ufe0f']) expect(titled(nothing)).toBe('(no subject)');
  for (const some of ['?', '🎉', 'مرحبا', ' x ', '山', '\u200bHello']) expect(titled(some)).toBe(some);
});
it('says that a message is encrypted where nothing else is known', () => {
  for (const nothing of ['...', '…', '[...]', 'Re: [...]', 'AW: Fwd: ...', '回复：...', ' [...] ']) {
    expect(topic(nothing, true)).toBe('Encrypted message');
    expect(topic(nothing, false)).toBe(nothing);
  }
  for (const some of ['Lunch', 'Re: Lunch', '... and another thing', 'What is it? ...']) expect(topic(some, true)).toBe(some);
  expect(topic('', true)).toBe('(no subject)');
});
