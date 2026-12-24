import { language } from '$lib/i18n/i18n.svelte';
import { afterEach, expect, test } from 'vitest';
import { attributed } from './attribution';

const ann = 'Ann &lt;<a href="mailto:ann@example.org">ann@example.org</a>&gt;';
const answer = `<div class="gmail_quote"><div dir="ltr" class="gmail_attr">On Tue, Jul 1, 2003 at 10:52 AM ${ann} wrote:<br></div><blockquote>On it wrote:<br></div></blockquote></div>`;
const forward = `<div class="gmail_quote"><div dir="ltr" class="gmail_attr">---------- Forwarded message ---------<br>From: ${ann}<br>Date: Tue, Jul 1, 2003 at 10:52 AM<br>Subject: $&amp; {who}<br>To: bob@example.org<br></div><br><div>Hi</div></div>`;
afterEach(async () => { localStorage.clear(); await language.use(''); });

test('in English nothing is touched', () => {
  expect(attributed(answer)).toBe(answer);
  expect(attributed(forward)).toBe(forward);
});
test('the line above the original is in the language of the user, and the original stays', async () => {
  await language.use('qps-rtl');
  const said = attributed(answer);
  expect(said).toContain('dir="rtl"');
  expect(said).toContain(ann);
  expect(said).not.toMatch(/On Tue|wrote:<br><\/div><blockquote>O/);
  expect(said.endsWith('<blockquote>On it wrote:<br></div></blockquote></div>')).toBe(true);
  const sent = attributed(forward);
  expect(sent).toContain('$&amp; {who}<br>');
  expect(sent).toContain(`${ann}<br>`);
  expect(sent).not.toContain('Forwarded message');
  expect(attributed('<div>Something else</div>')).toBe('<div>Something else</div>');
});
