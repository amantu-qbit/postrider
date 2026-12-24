<script lang="ts">
  // What kind of answer this is, and changing one's mind about it.
  import { answerAs, type AnswerKind } from '$lib/state/answering';
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { attempt, floating } from '$lib/state/ui.svelte';
  import Icon from '../Icon.svelte';
  import type { IconName } from '../icons.gen';
  import type { MenuItem } from '../Menu.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  const KINDS: Record<AnswerKind, [string, IconName]> = { reply: ['Reply', 'reply'], reply_all: ['Reply to all', 'replyall'], forward: ['Forward', 'forward'] };
  const kind = $derived(entry.draft.kind === 'new' ? 'reply' : entry.draft.kind);

  function choose(k: AnswerKind): void {
    attempt(answerAs(entry, k).then(() => {
      // A forwarded message needs somebody to go to first. An answer has that already.
      entry.focusOn = k === 'forward' ? 'to' : 'text';
      entry.handle?.focus();
    }));
  }
  function open(e: MouseEvent & { currentTarget: HTMLElement }): void {
    const items: MenuItem[] = [
      ...(Object.keys(KINDS) as AnswerKind[]).map((k): MenuItem => ({ label: KINDS[k][0], icon: KINDS[k][1], chosen: k === kind, run: () => choose(k) })),
      ...(entry.place === 'thread' ? ['separator' as const, { label: 'Change the subject', icon: 'edit' as const, run: () => entry.handle?.field('subject') }, { label: 'Open in its own window', icon: 'popout' as const, run: () => { composers.popOut(entry); composers.bring(entry); } }] : []),
    ];
    floating.openMenu(e.currentTarget, 'Kind of answer', items, 'start');
  }
</script>

<button type="button" aria-label="Kind of answer: {KINDS[kind][0]}" title={KINDS[kind][0]} aria-haspopup="menu" onclick={open}><Icon name={KINDS[kind][1]} size={17} /><span>{KINDS[kind][0]}</span><Icon name="down" size={13} /></button>

<style>
  button { display: flex; align-items: center; gap: 3px; flex: none; height: 30px; padding: 0 7px; border-radius: 8px; color: var(--text-2); }
  button:hover { background: var(--hover); color: var(--text); }
  /* Where it has a line of its own, there is room for the word. */
  span { display: none; padding: 0 2px 0 3px; }
  @container composer (max-width: 345px) { span { display: inline; } }
</style>
