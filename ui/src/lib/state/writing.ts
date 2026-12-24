// What can be done while writing. These keys only count inside a message, where they go before all
// others: the same ones may do something else in the rest of the app.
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
  { id: 'send', label: 'Send', icon: 'sent', keys: ['Mod+Enter'], when: open, run: with_((e) => void send(e)) },
  { id: 'send_archive', label: 'Send and archive the conversation', icon: 'archive', keys: ['Mod+Shift+Enter'], when: () => entry()?.draft.related != null, run: with_((e) => void send(e, { archive: true })) },
  { id: 'send_later', label: 'Send later…', icon: 'scheduled', keys: [], when: open, run: with_((e) => e.handle?.later()) },
  { id: 'attach', label: 'Attach files', icon: 'attach', keys: ['Mod+Shift+a'], when: open, run: with_((e) => e.handle?.attach()) },
  { id: 'add_cc', label: 'Add Cc recipients', icon: 'adduser', keys: ['Mod+Shift+c'], when: open, run: with_((e) => e.handle?.field('cc')) },
  { id: 'add_bcc', label: 'Add Bcc recipients', icon: 'adduser', keys: ['Mod+Shift+b'], when: open, run: with_((e) => e.handle?.field('bcc')) },
  { id: 'sender', label: 'Change the sender', icon: 'user', keys: ['Mod+Shift+f'], when: open, run: with_((e) => e.handle?.field('from')) },
  { id: 'emoji', label: 'Insert an emoji', icon: 'emoji', keys: ['Mod+Shift+2'], when: open, run: with_((e) => e.handle?.emoji()) },
  { id: 'link', label: 'Insert or change a link', icon: 'link', keys: ['Mod+k'], when: rich, run: with_((e) => e.handle?.link()) },
  { id: 'bold', label: 'Bold', icon: 'bold', keys: ['Mod+b'], when: rich, run: format((e) => e.toggle('B')) },
  { id: 'italic', label: 'Italic', icon: 'italic', keys: ['Mod+i'], when: rich, run: format((e) => e.toggle('I')) },
  { id: 'underline', label: 'Underline', icon: 'underline', keys: ['Mod+u'], when: rich, run: format((e) => e.toggle('U')) },
  { id: 'strike', label: 'Strikethrough', icon: 'strike', keys: ['Mod+Shift+x'], when: rich, run: format((e) => e.toggle('S')) },
  { id: 'font_next', label: 'Next font', icon: 'type', keys: ['Mod+Shift+6'], when: rich, run: format((e) => e.font(nextFont(e.formats().font, 1))) },
  { id: 'font_previous', label: 'Previous font', icon: 'type', keys: ['Mod+Shift+5'], when: rich, run: format((e) => e.font(nextFont(e.formats().font, -1))) },
  { id: 'larger', label: 'Larger text', icon: 'textsize', keys: ['Mod+Shift+Plus'], when: rich, run: format((e) => e.size(nextSize(e.formats().size, 1))) },
  { id: 'smaller', label: 'Smaller text', icon: 'textsize', keys: ['Mod+Shift+Minus'], when: rich, run: format((e) => e.size(nextSize(e.formats().size, -1))) },
  { id: 'text_color', label: 'Text colour…', icon: 'color', keys: ['Mod+Shift+t'], when: rich, run: with_((e) => e.handle?.color('color')) },
  { id: 'highlight', label: 'Highlight…', icon: 'highlighter', keys: ['Mod+Shift+h'], when: rich, run: with_((e) => e.handle?.color('highlight')) },
  { id: 'code', label: 'Code', icon: 'codeblock', keys: ['Mod+e'], when: rich, run: format((e) => e.toggleCode()) },
  { id: 'ol', label: 'Numbered list', icon: 'ol', keys: ['Mod+Shift+7'], when: rich, run: format((e) => e.list('OL')) },
  { id: 'ul', label: 'Bulleted list', icon: 'ul', keys: ['Mod+Shift+8'], when: rich, run: format((e) => e.list('UL')) },
  { id: 'quote', label: 'Quote', icon: 'quote', keys: ['Mod+Shift+9'], when: rich, run: format((e) => e.quote()) },
  { id: 'indent', label: 'Indent more', icon: 'indent', keys: ['Mod+]'], when: rich, run: format((e) => e.shift(1)) },
  { id: 'outdent', label: 'Indent less', icon: 'outdent', keys: ['Mod+['], when: rich, run: format((e) => e.shift(-1)) },
  { id: 'align_left', label: 'Align left', icon: 'alignleft', keys: ['Mod+Shift+l'], when: rich, run: format((e) => e.align('left')) },
  { id: 'align_center', label: 'Centre', icon: 'aligncenter', keys: ['Mod+Shift+e'], when: rich, run: format((e) => e.align('center')) },
  { id: 'align_right', label: 'Align right', icon: 'alignright', keys: ['Mod+Shift+r'], when: rich, run: format((e) => e.align('right')) },
  { id: 'clear_formats', label: 'Remove formatting', icon: 'clear', keys: ['Mod+\\'], when: rich, run: format((e) => e.plain()) },
  { id: 'next_draft', label: 'Next open message', icon: 'compose', keys: ['Mod+.'], when: () => composers.open.some((c) => !c.leaving), run: () => composers.next() },
  { id: 'close_draft', label: 'Save and close', icon: 'close', keys: ['Escape'], when: open, silent: true, run: with_((e) => void composers.close(e)) },
  { id: 'discard', label: 'Discard the message', icon: 'trash', keys: ['Mod+Shift+d'], when: open, run: with_((e) => void composers.discard(e)) },
];
export const writing: Command[] = items.map((c) => ({ ...c, group: 'In a message', scope: c.when === rich ? 'text' : 'message' }));
