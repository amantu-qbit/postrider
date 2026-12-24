<script lang="ts">
  import { along, t } from '$lib/i18n/i18n.svelte';
  // Formatted text in a form, for signatures and templates: the usual buttons and an editor below them.
  import type { IconName } from '../icons.gen';
  import { dialogs } from '$lib/state/ui.svelte';
  import { linkTarget } from '$lib/util/link';
  import { clean } from '$lib/util/sanitize';
  import type Squire from 'squire-rte';
  import Icon from '../Icon.svelte';
  import RichText from '../RichText.svelte';
  import Frame from './Frame.svelte';

  interface Props {
    label: string;
    /** What is there at first. Later changes of the property are ignored. */
    html: string;
    hint?: string;
    placeholder?: string;
    onchange: (html: string) => void;
  }
  let { label, html, hint, placeholder, onchange }: Props = $props();

  let text: RichText;
  /** Formats at the cursor. */
  let on = $state.raw<ReadonlySet<string>>(new Set());
  let at = $state(0);

  async function link(e: Squire): Promise<void> {
    if (on.has('A')) return void e.removeLink();
    for (let typed = '', text: string | undefined; ; text = t('app.aLinkLeadsToAWeb')) {
      const given = await dialogs.ask({ title: t('app.addALink'), text, confirm: t('common.add'), input: { label: t('common.address'), value: typed, placeholder: 'https://' } });
      if (given === null) return void e.focus();
      const url = linkTarget(given);
      // Without a selection the address itself is what one can click.
      if (url) return void e.focus().makeLink(url);
      typed = given;
    }
  }

  const tools: readonly { tag: string; icon: IconName; label: string; run: (e: Squire, on: boolean) => unknown }[] = [
    { tag: 'B', icon: 'bold', get label() { return t('action.bold'); }, run: (e, on) => (on ? e.removeBold() : e.bold()) },
    { tag: 'I', icon: 'italic', get label() { return t('action.italic'); }, run: (e, on) => (on ? e.removeItalic() : e.italic()) },
    { tag: 'U', icon: 'underline', get label() { return t('action.underline'); }, run: (e, on) => (on ? e.removeUnderline() : e.underline()) },
    { tag: 'A', icon: 'link', get label() { return t('app.link'); }, run: link },
    { tag: 'UL', icon: 'ul', get label() { return t('action.bulletedList'); }, run: (e, on) => (on ? e.removeList() : e.makeUnorderedList()) },
    { tag: '', icon: 'clear', get label() { return t('action.removeFormatting'); }, run: (e) => e.removeAllFormatting() },
  ];

  // The editor writes the same text in its own way, and reports changes that are none. Only another
  // text than at first is one, and a text without anything in it is no text.
  let untouched: string | null = null;
  function changed(): void {
    const now = clean(text.get());
    onchange(now === untouched ? html : /[^\s\u00a0]/.test(now.replace(/<(?!(?:img|hr|table|li)\b)[^>]*>|&nbsp;/g, '')) ? now : '');
  }
  function look(e: Squire): void {
    untouched ??= clean(e.getHTML());
    on = new Set(tools.filter((t) => t.tag && e.hasFormat(t.tag)).map((t) => t.tag));
  }
  function use(tool: (typeof tools)[number]): void {
    const e = text.editor();
    if (!e) return;
    tool.run(e, on.has(tool.tag));
    look(e);
  }
  function onkeydown(e: KeyboardEvent & { currentTarget: HTMLElement }): void {
    const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: tools.length - 1 }[along(e.key)];
    if (to === undefined) return;
    e.preventDefault();
    at = (to + tools.length) % tools.length;
    e.currentTarget.querySelectorAll('button')[at]?.focus();
  }
</script>

<Frame group {label} {hint}>
  {#snippet children()}<div class="box">
    <div class="tools" role="toolbar" aria-label={t('app.formattingOfLabel', { label })} tabindex="-1" {onkeydown}>
      {#each tools as t, i (t.icon)}
        <!-- Pressing a button must not take the selection out of the text. -->
        <button type="button" tabindex={i === at ? 0 : -1} aria-label={t.label} title={t.label} aria-pressed={t.tag ? on.has(t.tag) : undefined} onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()}
          onfocus={() => (at = i)} onclick={() => use(t)}><Icon name={t.icon} size={16} /></button>
      {/each}
    </div>
    <!-- To indent a list, the editor looks for one around the cursor, and does not stop at the edge of its own text. In a
         window that belongs to a list on the page, it would keep the Tab key for good. -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="scroll text" onkeydowncapture={(e) => { if (e.key === 'Tab' && !text.editor()?.hasFormat('LI')) e.stopPropagation(); }}>
      <RichText bind:this={text} {html} {label} {placeholder} onchange={changed} oncursor={look} />
    </div>
  </div>{/snippet}
</Frame>

<style>
  .box { border: 1px solid var(--line-3); border-radius: var(--r-2); background: var(--surface); overflow: hidden; }
  .box:has(.text :global(:focus)) { border-color: var(--accent); outline: 1px solid var(--accent); }
  .tools { display: flex; gap: 2px; padding: 4px; border-bottom: 1px solid var(--line); }
  .tools button { display: grid; place-items: center; width: 30px; height: 28px; border-radius: var(--r-1); color: var(--text-2); }
  .tools button:hover { background: var(--hover); color: var(--text); }
  .tools button[aria-pressed='true'] { background: var(--soft); color: var(--on-soft); }
  .tools button:focus-visible { outline-offset: -1px; }
  .text { display: flex; min-height: 104px; max-height: 240px; padding: 9px 12px; }
  .text > :global(*) { flex: 1; min-width: 0; min-height: 0; height: max-content; }
</style>
