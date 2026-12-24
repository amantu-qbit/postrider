<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A message being written, in a window of its own or below the conversation it answers.
  import { shell } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { keyName, showKeys, typing } from '$lib/state/keys';
  import { prefs } from '$lib/state/prefs.svelte';
  import { attempt, floating, toasts } from '$lib/state/ui.svelte';
  import type { Undoable } from '$lib/state/undo';
  import { drops } from '$lib/util/drops';
  import { NO_FORMATS, type Editor, type Formats } from '$lib/util/editor';
  import { composing } from '$lib/util/events';
  import { keepFocus } from '$lib/util/focus';
  import { onMount } from 'svelte';
  import Body from './compose/Body.svelte';
  import ColorMenu from './compose/ColorMenu.svelte';
  import Fields from './compose/Fields.svelte';
  import FileList from './compose/FileList.svelte';
  import FormatBar from './compose/FormatBar.svelte';
  import KindMenu from './compose/KindMenu.svelte';
  import LinkDialog from './compose/LinkDialog.svelte';
  import Lock from './compose/Lock.svelte';
  import { optionsMenu } from './compose/options';
  import Notices from './compose/Notices.svelte';
  import Quote from './compose/Quote.svelte';
  import SaveState from './compose/SaveState.svelte';
  import SendButton from './compose/SendButton.svelte';
  import TitleBar from './compose/TitleBar.svelte';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';
  import type { Anchor } from './Popover.svelte';

  let { entry }: { entry: OpenDraft } = $props();

  let root: HTMLElement;
  let below: HTMLElement;
  let fields: Fields;
  let body: Body;
  let sender: SendButton;
  let lock: Lock;
  let chooser: HTMLInputElement;
  let editor = $state.raw<Editor | null>(null);
  let formats = $state.raw<Formats>(NO_FORMATS);
  let linking = $state(false);
  let coloring = $state.raw<{ kind: 'color' | 'highlight'; anchor: Anchor; value: string } | null>(null);
  /** `formats` follows a moment after a change, and the picker begins with the colour that is there. */
  const pickColor = (kind: 'color' | 'highlight', anchor: Anchor) => { if (editor) coloring = { kind, anchor, value: editor.formats()[kind] }; };
  let emoji = $state.raw<Element | null>(null);
  let dropping = $state<'text' | 'files' | null>(null);
  /** Where the keyboard was, for when the window gets it back. */
  let last: HTMLElement | null = null;
  /** The subject, if the cursor was there last. */
  let subject: HTMLInputElement | null = null;

  const inline = $derived(entry.place === 'thread');
  const folded = $derived(!inline && entry.window === 'minimised');
  const draft = $derived(entry.draft);

  function focus(): void {
    if (entry.complaint?.at === 'recipients') { void fields.focus(fields.faulty()); return; }
    const to = entry.focusOn;
    entry.focusOn = null;
    if (to === 'to' || to === 'subject') void fields.focus(to);
    else if (to === 'text' || !last?.isConnected) entry.focusText();
    else last.focus();
  }
  async function attach(): Promise<void> {
    // Only the desktop shell has a dialog of its own. Everywhere else the browser does it.
    if (shell().onFileDrop) entry.files.addPaths(await shell().pickFiles({ title: t('action.attachFiles'), multiple: true }));
    else chooser.click();
  }

  onMount(() => {
    entry.handle = {
      focus, attach: () => attempt(attach()), editor: () => editor, field: (name) => void fields.focus(name),
      link: () => (linking = editor !== null),
      color: (kind) => { const at = editor?.getCursorPosition(); if (at) pickColor(kind, { x: at.left, y: at.bottom }); },
      emoji: () => (emoji = root.querySelector('[data-emoji]')), later: () => sender.schedule(), lock: () => lock.show(),
      drop: (paths, point) => body.takePaths(paths, zone(document.elementFromPoint(point.x, point.y)) === 'text' ? point : undefined, zone(document.elementFromPoint(point.x, point.y)) === 'text'),
    };
    if (!folded) focus();
    // The buttons as well, not only the line with the cursor.
    if (inline) root.scrollIntoView({ block: 'nearest' });
    return () => {
      entry.handle = null;
      clearTimeout(timer);
      // An answer goes with its conversation, unless it only moved to a window of its own. What it was
      // is still shown at this point, what it is comes a moment later.
      queueMicrotask(() => void composers.left(entry));
    };
  });

  /** After a button that is gone now, writing goes on. */
  const goOn = keepFocus(() => { if (composers.current === entry && !folded) entry.focusText(); });

  function onfocusin(e: FocusEvent): void {
    composers.activate(entry);
    const at = e.target as HTMLElement;
    if (at === root) return;
    last = at;
    // Buttons do not count: whoever uses one of them comes from somewhere.
    if (at.matches('input, textarea, [contenteditable]')) subject = at.matches('.subject') ? (at as HTMLInputElement) : null;
  }
  function insertEmoji(text: string): void {
    if (!subject?.isConnected) return body.insert(text);
    subject.setRangeText(text, subject.selectionStart ?? subject.value.length, subject.selectionEnd ?? subject.value.length, 'end');
    entry.change({ subject: subject.value });
    subject.focus();
  }

  /** The last time it was being sent while somebody went on writing. */
  let written: Undoable | null = null;
  /** After "Send", the key for undo is about that. In the text it would take back the last words, and the message would go without them. */
  function onkeydowncapture(e: KeyboardEvent): void {
    const { departure } = entry;
    const key = keyName(e);
    if (!departure || departure === written || !(key === 'Mod+z' || (key === 'z' && app.settings.keyboard_shortcuts && !typing(e.target)))) return;
    e.preventDefault();
    e.stopPropagation();
    departure.undo();
  }
  function onkeydown(e: KeyboardEvent): void {
    if (e.defaultPrevented || composing(e)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (!folded) void composers.close(entry);
    } else if (e.key === 'Tab' && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey && (e.target as Element).matches('.rich, textarea')) {
      // Tab and Enter send it, as many are used to. What lies in between, such as the files, is a step back from there.
      const next = below.querySelector<HTMLElement>('.notices button, .foot button');
      if (next) { e.preventDefault(); next.focus(); }
    }
  }

  // ── Files dropped on it, where the browser delivers them ──

  let timer: ReturnType<typeof setTimeout> | undefined;
  /** In the text, pictures become part of it. Everywhere else they are files like others. */
  const zone = (at: EventTarget | null): 'text' | 'files' => (editor && at instanceof Element && at.closest('.body') && root.contains(at) ? 'text' : 'files');
  function ondragover(e: DragEvent): void {
    if (!e.dataTransfer?.types.includes('Files')) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
    const pictures = [...e.dataTransfer.items].some((i) => i.type.startsWith('image/'));
    dropping = pictures ? zone(e.target) : 'files';
    // There is no reliable event for leaving: it is over when this one stops coming.
    clearTimeout(timer);
    timer = setTimeout(() => (dropping = null), 250);
  }
  function ondrop(e: DragEvent): void {
    if (!e.dataTransfer?.files.length) return;
    e.preventDefault();
    clearTimeout(timer);
    dropping = null;
    const into = zone(e.target) === 'text';
    const point = into ? { x: e.clientX, y: e.clientY } : undefined;
    const files = [...e.dataTransfer.files];
    // On Windows the shell never tells, for the sake of dragging within the window.
    drops.files(() => { if (composers.open.includes(entry)) body.take(files, point, into); }, shell().onFileDrop !== undefined && app.platform !== 'windows');
    composers.activate(entry);
  }
</script>

<!-- Keys and drops are handled for everything inside. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div bind:this={root} class={['composer', { inline, folded }]} role={inline ? 'region' : 'dialog'} aria-label={entry.title} data-composer={entry.key} tabindex="-1" aria-modal={!inline && entry.window === 'maximised' ? 'true' : undefined}
  {onkeydown} {onkeydowncapture} oninput={() => (written = entry.departure)} {ondragover} {ondrop} {onfocusin} {@attach goOn}>
  {#if !inline}<TitleBar {entry} />{/if}
  <div class="inside" hidden={folded} inert={entry.sending && entry.files.busy === 0}>
    <div class="head" {@attach toasts.keepOff(3)}>
      {#if draft.related !== null && draft.kind !== 'new'}<KindMenu {entry} />{/if}
      <Fields bind:this={fields} {entry} />
      {#if inline}<IconButton small icon="popout" label={t('compose.openInItsOwnWindow')} size={16} onclick={() => { composers.popOut(entry); composers.bring(entry); }} />{/if}
    </div>
    <div class="scroll middle">
      <Body bind:this={body} bind:editor bind:formats {entry} onlink={() => (linking = true)} />
      {#if draft.quote_html !== null}<Quote {entry} {editor} html={draft.quote_html} />{/if}
      <FileList {entry} />
    </div>
    <div bind:this={below} class="below" {@attach toasts.keepOff(3)}>
      <div class="notices"><Notices {entry} /></div>
      {#if editor && prefs.value.formats}<FormatBar {editor} {formats} coloring={coloring?.kind} oncolor={pickColor} />{/if}
      <div class="foot">
        <SendButton bind:this={sender} {entry} />
        <span class="icons">
          {#if editor}<IconButton small icon="formats" label={t('compose.formatting')} pressed={prefs.value.formats} onclick={() => prefs.set({ formats: !prefs.value.formats })} />{/if}
          <IconButton small icon="attach" label={t('action.attachFiles')} onclick={() => attempt(attach())} />
          {#if editor}<IconButton small icon="link" label={t('compose.link')} keys={showKeys('Mod+k')} onclick={() => (linking = true)} />{/if}
          <span data-emoji><IconButton small icon="emoji" label={t('compose.emoji')} keys={showKeys('Mod+Shift+2')} expanded={emoji !== null} popup="dialog" onclick={(e) => (emoji = e.currentTarget)} /></span>
          <Lock bind:this={lock} {entry} />
        </span>
        {#if inline}<span class="state"><SaveState {entry} /></span>{/if}
        <span class="end">
          <IconButton small icon="more" label={t('compose.moreOptions')} expanded={floating.menu?.label === t('compose.options') && composers.current === entry} onclick={(e) => optionsMenu(e.currentTarget, entry, (text) => body.insert(text))} />
          <IconButton small icon="trash" label={t('common.discard')} keys={showKeys('Mod+Shift+d')} onclick={() => void composers.discard(entry)} />
        </span>
      </div>
    </div>
    {#if dropping}<div class={['drop', dropping]}><span><Icon name={dropping === 'text' ? 'image' : 'attach'} size={20} />{dropping === 'text' ? t('compose.dropToPutItIntoThe') : t('compose.dropToAttach')}</span></div>{/if}
  </div>
</div>
<input bind:this={chooser} type="file" multiple hidden onchange={(e) => { const files = [...(e.currentTarget.files ?? [])]; e.currentTarget.value = ''; body.take(files, undefined, false); }} />

{#if linking && editor}<LinkDialog {editor} onclose={() => (linking = false)} />{/if}
{#if coloring && editor}<ColorMenu {...coloring} onclose={() => (coloring = null)} onpick={(kind, color) => { editor?.[kind](color); editor?.focus(); }} />{/if}
{#if emoji}{#await import('./compose/EmojiPicker.svelte') then { default: EmojiPicker }}{#if emoji}<EmojiPicker anchor={emoji} onclose={() => (emoji = null)} onpick={insertEmoji} />{/if}{/await}{/if}

<style>
  .composer { container: composer / inline-size; position: relative; display: flex; flex-direction: column; min-width: 0; height: 100%; outline: none; }
  .inside { position: relative; flex: 1; display: flex; flex-direction: column; min-height: 0; }
  .inside[hidden] { display: none; }
  .head { display: flex; flex: none; gap: 6px; padding: 0 16px; }
  .head > :global(.fields) { flex: 1; min-width: 0; }
  .head > :global(button) { margin-block: 3px 0; margin-inline: -8px 0; }
  .head > :global(.fields + button) { margin-block: 4px 0; margin-inline: 0 -8px; }
  .middle { flex: 1; display: flex; flex-direction: column; min-height: 0; padding: 0 16px; }
  .below { flex: none; padding: 0 12px 10px; }
  .notices:not(:empty) { padding-top: 4px; }
  .notices > :global(.notice) { margin-bottom: 6px; }
  .foot { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; min-height: 38px; }
  .icons { display: flex; align-items: center; gap: 1px; margin-inline-start: 6px; }
  .end { display: flex; margin-inline-start: auto; }
  /* What it says comes and goes, so it never decides about the lines. */
  .state { flex: 1 1 0; display: flex; justify-content: flex-end; min-width: 0; } .state > :global(span) { flex: 0 1 auto; }
  .drop { position: absolute; inset: 6px; display: grid; place-items: center; border: 2px dashed var(--accent); border-radius: var(--r-2); background: color-mix(in srgb, var(--surface) 82%, transparent); pointer-events: none; }
  .drop span { display: flex; align-items: center; gap: 10px; padding: 10px 18px; border-radius: var(--r-2); background: var(--fill); color: var(--on-fill); font-weight: 600; }

  /* In a conversation it is as tall as its text, and the buttons stay in reach. */
  .inline { height: auto; border: 1px solid var(--line-2); border-radius: var(--r-3); background: var(--surface); }
  .inline .middle { overflow: visible; min-height: 140px; }
  .inline .below { position: sticky; bottom: calc(0px - var(--space-below, 0px)); z-index: 3; border-radius: 0; border-end-end-radius: var(--r-3); border-end-start-radius: var(--r-3); background: var(--surface); }
  @container composer (max-width: 430px) { .icons { margin-inline-start: 2px; gap: 0; } }
  /* Everything stays in reach in a narrow window, and the recipients can be read. */
  @container composer (max-width: 345px) {
    .head { flex-wrap: wrap; gap: 0; }
    .head > :global(.fields) { order: 1; flex-basis: 100%; }
    .head > :global(.fields + button) { margin-inline-start: auto; }
    .icons { order: 1; flex-basis: 100%; margin-inline-start: -4px; }
  }
</style>
