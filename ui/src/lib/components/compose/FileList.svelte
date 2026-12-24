<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // What is attached, and what is on its way.
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { attempt, toasts } from '$lib/state/ui.svelte';
  import { fileIcon } from '$lib/util/files';
  import { fileSize } from '$lib/util/format';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  const { files } = $derived(entry);
  /** Pictures the browser cannot show. They are attached like any other file. */
  const blank = new SvelteSet<string>();
  /** From here on it matters: many servers refuse more than 25 MB, and mail grows by a third on its way. */
  const NOTED = 8_000_000;
  const RISKY = 18_000_000;

  /** Goes on with the next one, for whoever removes several with the keyboard. */
  function step(from: HTMLElement): void {
    const all = [...from.closest('ul')!.querySelectorAll<HTMLElement>('button.x')];
    const i = all.indexOf(from);
    (all[i + 1] ?? all[i - 1])?.focus();
  }
</script>

{#if files.listed.length + files.uploads.length > 0}
  <section aria-label={t('compose.attachedFiles')} {@attach toasts.keepOff(2)}>
    <ul>
      {#each files.listed as a (a.id)}
        <li>
          <span class="thumb">{#if a.preview_url && !blank.has(a.id)}<img src={a.preview_url} alt="" decoding="async" onerror={() => blank.add(a.id)} />{:else}<Icon name={fileIcon(a.mime, a.name)} size={18} />{/if}</span>
          <span class="name ellipsis" title={a.name}>{a.name}</span><small class="num">{fileSize(a.size)}</small>
          <button type="button" class="x" aria-label={t('compose.removeName', { name: a.name })} title={t('common.remove')} onclick={(e) => { step(e.currentTarget); attempt(files.remove(a)); }}><Icon name="close" size={15} /></button>
        </li>
      {/each}
      {#each files.uploads as u (u.key)}
        <li class={{ failed: u.error }} aria-busy={u.error === null} {@attach (li) => { if (!u.inline) li.scrollIntoView({ block: 'nearest' }); }}>
          <span class="thumb"><Icon name={u.error ? 'warning' : u.inline ? 'image' : fileIcon('', u.name)} size={18} /></span>
          <span class="about">
            <span class="top"><span class="name ellipsis" title={u.name}>{u.name}</span>{#if u.size !== null && !u.error}<small class="num">{fileSize(u.size)}</small>{/if}</span>
            {#if u.error}<small role="alert">{u.error}</small>{:else}<progress max="1" value={u.progress ?? undefined} aria-label={t('compose.attachingName', { name: u.name })}></progress>{/if}
          </span>
          {#if u.error}<button type="button" class="again" onclick={() => files.retry(u.key)}>{t('common.tryAgain')}</button>{/if}
          <button type="button" class="x" aria-label={u.error ? t('compose.removeName', { name: u.name }) : t('compose.stopAttachingName', { name: u.name })} title={u.error ? t('common.remove') : t('common.stop')} onclick={(e) => { step(e.currentTarget); files.dismiss(u.key); }}><Icon name="close" size={15} /></button>
        </li>
      {/each}
    </ul>
    {#if files.total >= NOTED}<p class={{ risky: files.total >= RISKY }}>{files.total >= RISKY ? t('compose.sizeInAllManyMailServers', { size: fileSize(files.total) }) : t('compose.sizeInAll', { size: fileSize(files.total) })}</p>{/if}
  </section>
{/if}

<style>
  section { flex: none; padding: 4px 0 12px; }
  ul { display: flex; flex-wrap: wrap; gap: 8px; margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 8px; max-width: min(100%, 320px); height: 38px; padding-inline-end: 5px; border: 1px solid var(--line-2); border-radius: var(--r-2); background: var(--surface); overflow: hidden; }
  .thumb { display: grid; place-items: center; flex: none; width: 36px; height: 100%; background: var(--sunken); color: var(--text-3); }
  img { width: 36px; height: 36px; object-fit: cover; }
  .name { min-width: 0; flex: 0 1 auto; font-weight: 550; }
  small { flex: none; font-size: 12px; color: var(--text-3); }
  .about { display: grid; gap: 4px; min-width: 150px; }
  .top { display: flex; gap: 8px; align-items: baseline; min-width: 0; }
  .x { flex: none; display: grid; place-items: center; width: 26px; height: 26px; border-radius: var(--r-2); color: var(--text-2); }
  .x:hover, .again:hover { background: var(--hover); }
  .again { flex: none; height: 26px; padding: 0 8px; border-radius: var(--r-1); font-size: 12.5px; font-weight: 620; }
  .failed { height: auto; min-height: 38px; max-width: 100%; border-color: var(--danger); color: var(--danger); }
  .failed .thumb { align-self: stretch; height: auto; background: var(--danger-soft); color: inherit; }
  .failed .about { gap: 0; padding: 4px 0; }
  .failed small { flex: 0 1 auto; color: inherit; white-space: normal; }
  progress { appearance: none; width: 100%; height: 3px; border: 0; border-radius: 2px; background: var(--sunken); overflow: hidden; }
  progress::-webkit-progress-bar { background: var(--sunken); }
  progress::-webkit-progress-value { background: var(--accent); }
  progress:indeterminate { background: linear-gradient(90deg, var(--sunken) 30%, var(--accent) 50%, var(--sunken) 70%) 0 0 / 200% 100%; animation: run 1.1s linear infinite; }
  progress:indeterminate::-webkit-progress-bar { background: transparent; }
  @keyframes run { from { background-position: 100% 0; } to { background-position: -100% 0; } }
  p { padding-top: 8px; font-size: 12.5px; color: var(--text-3); }
  .risky { color: var(--warn); }
</style>
