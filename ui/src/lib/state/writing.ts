// What can be done while writing. These keys only count inside a message, where they go before all
// others: the same ones may do something else in the rest of the app.
import { t } from '$lib/i18n/i18n.svelte';
import type { Command } from './commands';
import { composers } from './composer.svelte';
import type { OpenDraft } from './draft.svelte';
import { send } from './sending';
import type { Editor } from '$lib/util/editor';
import { nextFont, nextSize } from '$lib/util/fonts';

const entry = () => composers.current;
const open = () => entry() !== null;
const editor = () => entry()?.handle?.editor() ?? null;
const rich = () => editor() !== null;
const with_ = (work: (entry: OpenDraft) => void) => () => { const e = entry(); if (e) work(e); };
/** Afterwards, writing goes on where it was. */
const format = (work: (editor: Editor) => void) => () => { const e = editor(); if (e) { work(e); e.focus(); } };

type Item = Omit<Command, 'group' | 'scope' | 'always'>;
const items: Item[] = [
  { id: 'send', get label() { return t('action.send'); }, icon: 'sent', keys: ['Mod+Enter'], when: open, run: with_((e) => void send(e)) },
  { id: 'send_archive', get label() { return t('commands.sendAndArchiveTheConversation'); }, icon: 'archive', keys: ['Mod+Shift+Enter'], when: () => entry()?.draft.related != null, run: with_((e) => void send(e, { archive: true })) },
  { id: 'send_later', get label() { return t('action.sendLater2'); }, icon: 'scheduled', keys: [], when: open, run: with_((e) => e.handle?.later()) },
  { id: 'attach', get label() { return t('action.attachFiles'); }, icon: 'attach', keys: ['Mod+Shift+a'], when: open, run: with_((e) => e.handle?.attach()) },
  { id: 'add_cc', get label() { return t('commands.addCcRecipients'); }, icon: 'adduser', keys: ['Mod+Shift+c'], when: open, run: with_((e) => e.handle?.field('cc')) },
  { id: 'add_bcc', get label() { return t('commands.addBccRecipients'); }, icon: 'adduser', keys: ['Mod+Shift+b'], when: open, run: with_((e) => e.handle?.field('bcc')) },
  { id: 'sender', get label() { return t('commands.changeTheSender'); }, icon: 'user', keys: ['Mod+Shift+f'], when: open, run: with_((e) => e.handle?.field('from')) },
  { id: 'emoji', get label() { return t('commands.insertAnEmoji'); }, icon: 'emoji', keys: ['Mod+Shift+2'], when: open, run: with_((e) => e.handle?.emoji()) },
  { id: 'link', get label() { return t('commands.insertOrChangeALink'); }, icon: 'link', keys: ['Mod+k'], when: rich, run: with_((e) => e.handle?.link()) },
  { id: 'bold', get label() { return t('action.bold'); }, icon: 'bold', keys: ['Mod+b'], when: rich, run: format((e) => e.toggle('B')) },
  { id: 'italic', get label() { return t('action.italic'); }, icon: 'italic', keys: ['Mod+i'], when: rich, run: format((e) => e.toggle('I')) },
  { id: 'underline', get label() { return t('action.underline'); }, icon: 'underline', keys: ['Mod+u'], when: rich, run: format((e) => e.toggle('U')) },
  { id: 'strike', get label() { return t('action.strikethrough'); }, icon: 'strike', keys: ['Mod+Shift+x'], when: rich, run: format((e) => e.toggle('S')) },
  { id: 'font_next', get label() { return t('commands.nextFont'); }, icon: 'type', keys: ['Mod+Shift+6'], when: rich, run: format((e) => e.font(nextFont(e.formats().font, 1))) },
  { id: 'font_previous', get label() { return t('commands.previousFont'); }, icon: 'type', keys: ['Mod+Shift+5'], when: rich, run: format((e) => e.font(nextFont(e.formats().font, -1))) },
  { id: 'larger', get label() { return t('commands.largerText'); }, icon: 'textsize', keys: ['Mod+Shift+Plus'], when: rich, run: format((e) => e.size(nextSize(e.formats().size, 1))) },
  { id: 'smaller', get label() { return t('commands.smallerText'); }, icon: 'textsize', keys: ['Mod+Shift+Minus'], when: rich, run: format((e) => e.size(nextSize(e.formats().size, -1))) },
  { id: 'text_color', get label() { return t('commands.textColour'); }, icon: 'color', keys: ['Mod+Shift+t'], when: rich, run: with_((e) => e.handle?.color('color')) },
  { id: 'highlight', get label() { return t('commands.highlight'); }, icon: 'highlighter', keys: ['Mod+Shift+h'], when: rich, run: with_((e) => e.handle?.color('highlight')) },
  { id: 'code', get label() { return t('action.code'); }, icon: 'codeblock', keys: ['Mod+e'], when: rich, run: format((e) => e.toggleCode()) },
  { id: 'ol', get label() { return t('action.numberedList'); }, icon: 'ol', keys: ['Mod+Shift+7'], when: rich, run: format((e) => e.list('OL')) },
  { id: 'ul', get label() { return t('action.bulletedList'); }, icon: 'ul', keys: ['Mod+Shift+8'], when: rich, run: format((e) => e.list('UL')) },
  { id: 'quote', get label() { return t('action.quote'); }, icon: 'quote', keys: ['Mod+Shift+9'], when: rich, run: format((e) => e.quote()) },
  { id: 'indent', get label() { return t('action.indentMore'); }, icon: 'indent', keys: ['Mod+]'], when: rich, run: format((e) => e.shift(1)) },
  { id: 'outdent', get label() { return t('action.indentLess'); }, icon: 'outdent', keys: ['Mod+['], when: rich, run: format((e) => e.shift(-1)) },
  { id: 'align_left', get label() { return t('commands.alignLeft'); }, icon: 'alignleft', keys: ['Mod+Shift+l'], when: rich, run: format((e) => e.align('left')) },
  { id: 'align_center', get label() { return t('commands.centre'); }, icon: 'aligncenter', keys: ['Mod+Shift+e'], when: rich, run: format((e) => e.align('center')) },
  { id: 'align_right', get label() { return t('commands.alignRight'); }, icon: 'alignright', keys: ['Mod+Shift+r'], when: rich, run: format((e) => e.align('right')) },
  { id: 'clear_formats', get label() { return t('action.removeFormatting'); }, icon: 'clear', keys: ['Mod+\\'], when: rich, run: format((e) => e.plain()) },
  { id: 'next_draft', get label() { return t('commands.nextOpenMessage'); }, icon: 'compose', keys: ['Mod+.'], when: () => composers.open.some((c) => !c.leaving), run: () => composers.next() },
  { id: 'close_draft', get label() { return t('commands.saveAndClose'); }, icon: 'close', keys: ['Escape'], when: open, silent: true, run: with_((e) => void composers.close(e)) },
  { id: 'discard', get label() { return t('commands.discardTheMessage'); }, icon: 'trash', keys: ['Mod+Shift+d'], when: open, run: with_((e) => void composers.discard(e)) },
];
export const writing: Command[] = items.map((c) => ({ ...c, get label() { return c.label; }, group: 'In a message', scope: c.when === rich ? 'text' : 'message' }));
