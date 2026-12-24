<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import type { Attachment } from '$lib/ipc/client';
  import { openAttachment, saveAttachments } from '$lib/state/attachments';
  import { once } from '$lib/util/events';
  import { fileIcon } from '$lib/util/files';
  import { fileSize } from '$lib/util/format';
  import { visible } from '$lib/util/visible';
  import Icon from './Icon.svelte';
  import IconButton from './IconButton.svelte';

  let { message_id, items }: { message_id: number; items: Attachment[] } = $props();
  const total = $derived(items.reduce((n, a) => n + a.size, 0));
  /** Addresses of pictures that turned out to be none, or that are not on this device while there is no network. */
  const broken = new SvelteSet<string>();
  /** However long a name is, its end says what kind of file it is. */
  const ending = (name: string) => /(?<=.)\.[^.\s]{1,8}$/.exec(name)?.[0] ?? '';
</script>

<section aria-label={t('message.attachments')}>
  <header>
    <span>{t('message.countAttachments', { count: items.length })} · {fileSize(total)}</span>
    {#if items.length > 1}<button type="button" onclick={once(() => saveAttachments(message_id, []))}><Icon name="download" size={15} />{t('message.saveAll')}</button>{/if}
  </header>
  <ul>
    {#each items as a (a.part)}
      {const name = $derived(visible(a.name))}
      <li class={{ danger: a.dangerous }}>
        <button type="button" class="open" title={t('message.openName', { name })} aria-label={a.dangerous ? t('message.openNameSizeCanRunPrograms', { name, size: fileSize(a.size) }) : t('message.openNameSize', { name, size: fileSize(a.size) })} onclick={once(() => openAttachment(a))}>
          <span class="thumb">{#if a.preview_url && !broken.has(a.preview_url)}<img src={a.preview_url} alt="" loading="lazy" decoding="async" onerror={() => broken.add(a.preview_url!)} />{:else}<Icon name={a.dangerous ? 'warning' : fileIcon(a.mime, a.name)} size={24} />{/if}</span>
          <span class="about"><bdi class="name"><span class="ellipsis">{name.slice(0, name.length - ending(name).length)}</span>{ending(name)}</bdi><small class="num">{a.dangerous ? t('message.sizeCanRunPrograms', { size: fileSize(a.size) }) : fileSize(a.size)}</small></span>
        </button>
        <IconButton small icon="download" label={t('message.saveName', { name })} onclick={once(() => saveAttachments(message_id, [a.part]))} />
      </li>
    {/each}
  </ul>
</section>

<style>
  section { margin-top: 18px; padding-top: 12px; border-top: 1px solid var(--line); }
  header { display: flex; align-items: center; justify-content: space-between; min-height: 30px; color: var(--text-2); font-size: 12.5px; }
  header button { display: flex; align-items: center; gap: 7px; height: 28px; padding: 0 10px; border-radius: var(--r-1); color: var(--accent); font-weight: 620; }
  header button:hover { background: var(--hover); }
  ul { display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); gap: 10px; margin: 6px 0 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; padding-inline-end: 6px; border: 1px solid var(--line-2); border-radius: var(--r-2); overflow: hidden; }
  li:hover { background: var(--hover); }
  .open { flex: 1; min-width: 0; display: flex; align-items: center; gap: 12px; text-align: start; }
  .open:focus-visible { outline-offset: -2px; }
  .thumb { display: grid; place-items: center; flex: none; width: 56px; height: 56px; background: var(--sunken); color: var(--text-3); overflow: hidden; }
  img { width: 100%; height: 100%; object-fit: cover; }
  .about { min-width: 0; display: grid; grid-template-columns: minmax(0, 1fr); }
  .name { display: flex; font-weight: 550; white-space: nowrap; }
  small { font-size: 12px; color: var(--text-3); }
  .danger .thumb, .danger small { color: var(--danger); }
</style>
