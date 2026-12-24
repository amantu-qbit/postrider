// "On Tue, Jul 1, 2003 at 10:52 AM Ann <ann@example.org> wrote:" above the original, in the language of the user. The
// engine writes it in English, like everybody does; those who read the answer mostly speak the language of who answers.
import { language, t } from '$lib/i18n/i18n.svelte';
import { fmt } from './format';

const DATE = String.raw`(\w{3}, \w{3} \d{1,2}, \d+ at \d{1,2}:\d{2} [AP]M)`;
const ANSWER = new RegExp(`^<div class="gmail_quote"><div dir="ltr" class="gmail_attr">On ${DATE} (.*?) wrote:<br></div>`);
const FORWARD = new RegExp(`^<div class="gmail_quote"><div dir="ltr" class="gmail_attr">-+ Forwarded message -+<br>From: (.*?)<br>Date: ${DATE}<br>Subject: (.*?)<br>To: (.*?)<br>(?:Cc: (.*?)<br>)?</div>`);

const escape = (s: string): string => s.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
const when = (date: string): string => {
  const at = Date.parse(date.replace(/^\w+, /, '').replace(' at ', ' '));
  return Number.isNaN(at) ? date : fmt({ weekday: 'short', year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }).format(at);
};
/** Texts of the catalogue are text, and names and addresses come as HTML that the engine has made safe. */
const line = (text: string, html: string): string => escape(text).replace('\u0001', () => html);

/** `quote`: what an answer begins with, see `quote_reply` in crates/mime. Whatever does not look like that stays as it is. */
export function attributed(quote: string): string {
  if (language.tag === 'en') return quote;
  const head = `<div class="gmail_quote"><div dir="${language.rtl ? 'rtl' : 'ltr'}" class="gmail_attr">`;
  const answer = ANSWER.exec(quote);
  if (answer) return `${head}${line(t('compose.onDateWhoWrote', { date: when(answer[1]!), who: '\u0001' }), answer[2]!)}<br></div>${quote.slice(answer[0].length)}`;
  const forward = FORWARD.exec(quote);
  if (!forward) return quote;
  const [all, from, date, subject, to, cc] = forward;
  const field = (name: string, html: string) => `${escape(name)} ${html}<br>`;
  return `${head}---------- ${escape(t('compose.forwardedMessage'))} ---------<br>${field(t('compose.forwardedFrom'), from!)}${field(t('compose.forwardedDate'), escape(when(date!)))}${field(t('compose.forwardedSubject'), subject!)}${field(t('compose.forwardedTo'), to!)}${cc ? field(t('compose.forwardedCc'), cc) : ''}</div>${quote.slice(all.length)}`;
}
