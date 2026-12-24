<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Everything the app can do, and every place in it, by name.
  import { app, composeRequests } from '$lib/state/app.svelte';
  import { commands } from '$lib/state/commands';
  import { showKeys } from '$lib/state/keys';
  import { router } from '$lib/state/router.svelte';
  import { floating } from '$lib/state/ui.svelte';
  import { composing } from '$lib/util/events';
  import { modal } from '$lib/util/focus';
  import { rank } from '$lib/util/rank';
  import { tick } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons.gen';

  interface Entry { id: string; label: string; note: string; icon: IconName; color?: string | null; keys?: string; run: () => void }

  let text = $state('');
  let at = $state(0);
  let results: HTMLDivElement;

  // What is possible is decided when the palette opens: opening it does not change the selection.
  const all: Entry[] = [
    ...commands.filter((c) => !c.silent && (!c.when || c.when())).map((c): Entry => ({ id: c.id, label: c.label, note: c.group === 'Go to' ? t('commands.goTo') : '', icon: c.icon, keys: c.keys[0], run: c.run })),
    ...app.mailboxes.filter((m) => !m.role && !m.hidden && m.selectable).map((m): Entry => ({
      id: `box-${m.id}`, label: m.name, note: app.multi ? (app.accountById.get(m.account_id)?.name ?? '') : m.kind === 'label' ? t('mailbox.label') : t('mailbox.folder'), icon: m.kind === 'label' ? 'label' : 'folder', color: m.color,
      run: () => router.openView({ type: 'mailbox', mailbox_id: m.id }),
    })),
    ...(app.multi ? app.active.map((a): Entry => ({ id: `account-${a.id}`, label: t('commands.inboxOfName', { name: a.name }), note: a.email, icon: 'inbox', run: () => router.openView({ type: 'role', role: 'inbox', account_id: a.id, category: null }) })) : []),
    ...app.templates.map((x): Entry => ({ id: `template-${x.id}`, label: t('commands.writeFromName', { name: x.name }), note: t('commands.template'), icon: 'template', run: () => composeRequests.open({ type: 'template', template_id: x.id }) })),
  ];
  const search: Entry | null = $derived(text.trim() ? { id: 'search', label: t('commands.searchMailForText', { text: text.trim() }), note: '', icon: 'search', run: () => router.openView({ type: 'search', query: text.trim(), account_id: null }) } : null);
  const shown = $derived([...rank(all, text, (e) => `${e.label} ${e.note}`).slice(0, 50), ...(search ? [search] : [])]);

  const close = () => (floating.overlay = null);
  function run(e: Entry | undefined): void {
    if (!e) return;
    close();
    // After the dialog has given the focus back.
    void tick().then(() => e.run());
  }
  function onkeydown(e: KeyboardEvent): void {
    e.stopPropagation();
    if (composing(e)) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      at = (at + (e.key === 'ArrowDown' ? 1 : -1) + shown.length) % shown.length;
      void tick().then(() => results.querySelector('.at')?.scrollIntoView({ block: 'nearest' }));
    } else if (e.key === 'Enter') run(shown[at]);
    else return;
    e.preventDefault();
  }
</script>

<dialog {@attach modal} aria-label={t('commands.commandPalette')} oncancel={(e) => { e.preventDefault(); close(); }} onclick={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="find">
    <Icon name="search" size={18} />
    <!-- svelte-ignore a11y_autofocus -->
    <input bind:value={text} autofocus placeholder={t('commands.whatDoYouWantToDo')} aria-label={t('commands.command')} role="combobox" aria-expanded="true" aria-controls="palette" aria-activedescendant="palette-{at}" autocomplete="off" spellcheck="false"
      oninput={() => (at = 0)} {onkeydown} />
  </div>
  <div bind:this={results} id="palette" class="scroll results" role="listbox" aria-label={t('commands.commands')}>
    {#each shown as e, i (e.id)}
      <button type="button" id="palette-{i}" role="option" aria-selected={i === at} class={{ at: i === at }} tabindex="-1" onpointermove={() => (at = i)} onclick={() => run(e)}>
        <span class="icon" style={e.color ? `color:${e.color}` : undefined}><Icon name={e.icon} size={17} fill={!!e.color} /></span>
        <span class="ellipsis">{e.label}</span><small class="ellipsis">{e.note}</small>{#if e.keys}<kbd>{showKeys(e.keys)}</kbd>{/if}
      </button>
    {/each}
  </div>
</dialog>

<style>
  dialog { width: min(580px, calc(100vw - 32px)); margin-top: 12vh; padding: 0; border: 1px solid var(--line); border-radius: var(--r-3); background: var(--raised); color: var(--text); box-shadow: var(--shadow-3); overflow: hidden; }
  dialog::backdrop { background: var(--scrim); }
  .find { display: flex; align-items: center; gap: 12px; padding: 0 18px; border-bottom: 1px solid var(--line); color: var(--text-3); }
  input { flex: 1; min-width: 0; height: 52px; border: 0; background: none; font-size: 16px; color: var(--text); }
  input:focus-visible { outline: none; }
  .results { max-height: min(420px, 60vh); padding: 6px; }
  button { display: flex; align-items: center; gap: 12px; width: 100%; height: 36px; padding: 0 12px; border-radius: var(--r-1); text-align: start; }
  .at { background: var(--hover); }
  .icon { color: var(--text-3); }
  small { flex: 1; font-size: 12.5px; color: var(--text-3); }
  kbd { font: inherit; font-size: 12px; color: var(--text-3); }
</style>
