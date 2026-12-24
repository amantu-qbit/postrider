<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { app } from '$lib/state/app.svelte';
  import { commands, groupNames, groups } from '$lib/state/commands';
  import { showKeys, works } from '$lib/state/keys';
  import { attempt, floating } from '$lib/state/ui.svelte';
  import { modal } from '$lib/util/focus';
  import IconButton from './IconButton.svelte';

  const lists = groups.map((name) => ({ name, items: commands.filter((c) => c.group === name && c.keys.length > 0 && (c.id !== 'lock' || app.passphrase)) }));
  const close = () => (floating.overlay = null);
</script>

<dialog {@attach modal} aria-labelledby="shortcuts-title" oncancel={(e) => { e.preventDefault(); close(); }} onkeydown={(e) => { if (e.key !== 'Escape') e.stopPropagation(); }}
  onclick={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="scroll body">
    <header><h2 id="shortcuts-title">{t('action.keyboardShortcuts')}</h2><IconButton icon="close" label={t('common.close')} onclick={close} /></header>
    {#if !app.settings.keyboard_shortcuts}
      <p>{t('commands.singleKeyShortcutsAreOff')} <button type="button" onclick={() => attempt(app.save({ keyboard_shortcuts: true }))}>{t('commands.turnThemOn')}</button></p>
    {/if}
    <div class="groups">
      {#each lists as g (g.name)}
        <section>
          <h3>{groupNames[g.name]}</h3>
          <dl>
            {#each g.items as c (c.id)}
              <div class={{ off: !c.keys.some((k) => works(c, k)) }}><dt>{c.label}</dt><dd>{#each c.keys.slice(0, 2) as k, i (k)}{#if i > 0}<span class="or">{t('commands.or')}</span>{/if}<kbd class={{ off: !works(c, k) }}>{showKeys(k)}</kbd>{/each}</dd></div>
            {/each}
          </dl>
        </section>
      {/each}
    </div>
  </div>
</dialog>

<style>
  dialog { width: min(860px, calc(100vw - 32px)); max-height: min(760px, calc(100vh - 48px)); padding: 0; border: 1px solid var(--line); border-radius: var(--r-3); background: var(--raised); color: var(--text); box-shadow: var(--shadow-3); overflow: hidden; }
  dialog::backdrop { background: var(--scrim); }
  .body { max-height: inherit; padding: 16px 24px 24px; }
  header { display: flex; align-items: center; justify-content: space-between; margin-inline-end: -8px; }
  h2 { font-size: 18px; font-weight: 600; }
  p { margin: 4px 0 12px; color: var(--text-2); }
  p button { color: var(--accent); font-weight: 600; }
  .groups { columns: 2; column-gap: 40px; }
  section { break-inside: avoid; padding-top: 14px; }
  h3 { padding-bottom: 6px; border-bottom: 1px solid var(--line); font-weight: 650; color: var(--accent); }
  dl { margin: 6px 0 0; }
  dl div { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 29px; }
  dd { display: flex; align-items: center; gap: 6px; margin: 0; white-space: nowrap; }
  kbd { min-width: 24px; padding: 1px 7px; border: 1px solid var(--line-2); border-bottom-width: 2px; border-radius: 6px; font: inherit; font-size: 12px; text-align: center; color: var(--text-2); }
  .or { font-size: 12px; color: var(--text-3); }
  .off { opacity: 0.45; }
  @media (max-width: 720px) { .groups { columns: 1; } }
</style>
