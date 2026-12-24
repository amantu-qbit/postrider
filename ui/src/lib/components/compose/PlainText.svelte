<script lang="ts">
  // The message without formatting. It is stored as HTML all the same, with one element for each line.
  import type { TextView } from '$lib/state/draft.svelte';
  import { htmlToText, textToHtml } from '$lib/util/plaintext';
  import { findSignature, SIGNATURE } from '$lib/util/signature';
  import { untrack } from 'svelte';

  interface Props {
    /** What is there at first. Later changes of the property are ignored. */
    html: string;
    label: string;
    onchange: () => void;
    /** Called with the text when it is there. Returns what to do before it goes away. */
    onready: (view: TextView & { insert: (text: string) => void; place: (caret: readonly number[]) => void }) => () => void;
  }
  let { html, label, onchange, onready }: Props = $props();

  /** The signature as text. As long as it is in the message, it can follow the sender. */
  let signature = '';
  const fits = typeof CSS !== 'undefined' && CSS.supports('field-sizing', 'content');

  function start(node: HTMLTextAreaElement): () => void {
    const grow = () => {
      if (fits) return;
      node.style.height = 'auto';
      node.style.height = `${node.scrollHeight}px`;
    };
    const load = (next: string) => {
      const own = new DOMParser().parseFromString(next, 'text/html').querySelector(SIGNATURE);
      signature = own ? htmlToText(own.innerHTML) : '';
      node.value = htmlToText(next);
      grow();
    };
    /** Where the signature is, if nobody has changed it. The text can go on below it. */
    const signed = (): [from: number, to: number] | null => {
      const at = signature === '' ? -1 : `\n${node.value}\n`.lastIndexOf(`\n${signature}\n`);
      return at < 0 ? null : [at, at + signature.length];
    };
    const replace = ([from, to]: [number, number], text: string) => {
      const at = node.selectionStart;
      node.value = node.value.slice(0, from) + text + node.value.slice(to);
      const next = at < to ? Math.min(at, from + text.length) : at + text.length - (to - from);
      node.setSelectionRange(next, next);
      grow();
      onchange();
    };
    const input = () => { grow(); onchange(); };
    node.addEventListener('input', input);
    const leave = untrack(() => {
      load(html);
      const end = node.value.slice(0, signed()?.[0]).replace(/\n$/, '').length;
      node.setSelectionRange(end, end);
      return onready({
        read: () => {
          const { value } = node;
          const here = signed();
          if (!here) return textToHtml(value);
          const [from, to] = here;
          return `${from > 0 ? textToHtml(value.slice(0, from - 1)) : ''}<div class="${SIGNATURE.slice(1)}" dir="auto">${textToHtml(signature)}</div>${to < value.length ? textToHtml(value.slice(to + 1)) : ''}`;
        },
        write: load,
        focus: () => node.focus(),
        caret: () => [node.selectionStart],
        place: ([at = 0]) => node.setSelectionRange(at, at),
        sign: (old, next, sure) => {
          const text = htmlToText(next);
          const here = signed();
          // One that was deleted stays deleted.
          if (!here && signature === '' && htmlToText(old) !== '') return true;
          if (!here && signature !== '' && !sure) return false;
          const at = here ?? findSignature(node.value, signature);
          signature = text;
          if (at) {
            // Without one, the line above it is of no use either.
            if (text === '' && at[1] === node.value.length && node.value[at[0] - 1] === '\n') at[0]--;
            replace(at, text);
          } else if (text !== '') {
            const end = node.value.replace(/\n*$/, '').length;
            replace([end, node.value.length], `\n\n${text}`);
          }
          return true;
        },
        insert: (text) => { node.setRangeText(text, node.selectionStart, node.selectionEnd, 'end'); input(); node.focus(); },
      });
    });
    return () => { leave(); node.removeEventListener('input', input); };
  }
</script>

<textarea {@attach start} class="selectable" aria-label={label} spellcheck="true" dir="auto" rows="4"></textarea>

<style>
  textarea { flex: 1 0 auto; display: block; width: 100%; padding: 0; border: 0; resize: none; overflow: hidden; background: none; outline: none; line-height: 1.5; field-sizing: content; }
</style>
