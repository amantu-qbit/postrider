<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The one place that renders menus and pickers, whoever opened them.
  import { act } from '$lib/state/actions.svelte';
  import { colorName, labelColors } from '$lib/state/mailboxes';
  import { floating } from '$lib/state/ui.svelte';
  import BoxDialog from './BoxDialog.svelte';
  import Icon from './Icon.svelte';
  import MailboxPicker from './MailboxPicker.svelte';
  import Menu from './Menu.svelte';
  import Popover from './Popover.svelte';
  import SnoozePicker from './SnoozePicker.svelte';

  const close = () => (floating.picker = null);
</script>

{#if floating.menu}
  {#key floating.menu}
    <Menu {...floating.menu} onclose={() => (floating.menu = null)} />
  {/key}
{/if}

{#if floating.picker}
  {#key floating.picker}
    <!-- Not derived: what was asked for is still needed after closing. -->
    {const p = floating.picker}
    {#if p.kind === 'snooze'}
      <Popover anchor={p.anchor} onclose={close} label={t('action.snooze')} role="menu"><SnoozePicker purpose="snooze" onpick={(until) => { close(); void act({ type: 'snooze', until }, p.target); }} /></Popover>
    {:else if p.kind === 'color'}
      <Popover anchor={p.anchor} onclose={close} label={t('app.colour')}>
        <div class="colors">
          {#each labelColors as c (c)}
            <button type="button" style="background:{c}" aria-label={colorName(c)} title={colorName(c)} aria-pressed={c === p.value} data-autofocus={c === p.value || undefined} onclick={() => { close(); p.onpick(c); }}>{#if c === p.value}<Icon name="check" size={15} />{/if}</button>
          {/each}
          <button type="button" class="none" aria-label={t('app.noColour')} title={t('app.noColour')} onclick={() => { close(); p.onpick(null); }}><Icon name="close" size={15} /></button>
        </div>
      </Popover>
    {:else}
      <Popover anchor={p.anchor} onclose={close} label={p.kind === 'move' ? t('action.moveTo') : t('action.labels')}><MailboxPicker kind={p.kind} target={p.target} onclose={close} /></Popover>
    {/if}
  {/key}
{/if}

{#if floating.box}
  {#key floating.box}<BoxDialog {...floating.box} />{/key}
{/if}

<style>
  .colors { display: grid; grid-template-columns: repeat(7, 28px); gap: 6px; padding: 6px; }
  button { display: grid; place-items: center; width: 28px; height: 28px; border-radius: 50%; color: #fff; }
  button:hover { box-shadow: 0 0 0 2px var(--raised), 0 0 0 4px var(--line-2); }
  .none { border: 1px solid var(--line-2); color: var(--text-3); }
</style>
