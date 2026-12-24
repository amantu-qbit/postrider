<script lang="ts">
  import Dialog from '$lib/components/Dialog.svelte';
  import Toasts from '$lib/components/Toasts.svelte';
  import { shell } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { attached } from '$lib/state/attached.svelte';
  import { keyName } from '$lib/state/keys';
  import { list } from '$lib/state/list.svelte';
  import { dialogs, floating, selection, toasts } from '$lib/state/ui.svelte';
  import { forgetAll } from '$lib/state/undo';
  import { zoom } from '$lib/state/zoom.svelte';
  import { onlyMeant } from '$lib/util/events';
  import { untrack } from 'svelte';
  import Gate from './views/Gate.svelte';
  import Main from './views/Main.svelte';
  import Splash from './views/Splash.svelte';

  void app.start();

  // Nothing that was on screen may survive the lock. What the lock screen says and asks itself comes later.
  $effect(() => {
    if (app.phase === 'locked') untrack(() => {
      list.clear();
      selection.clear();
      toasts.clear();
      forgetAll();
      dialogs.current?.resolve(null);
      attached.clear();
      Object.assign(floating, { menu: null, picker: null, overlay: null });
    });
  });
  $effect(() => { if (app.phase === 'open') app.setBadge(app.inboxUnread); });

  // Only the window knows whether somebody is there. The engine locks after a while without anybody, and it asks a server that
  // does not announce new mail more often while there is one who may be waiting for it. While a message has the focus its frame
  // keeps the keys to itself, so scrolling and the pointer count as well.
  let told = 0;
  const present = () => {
    if (app.phase !== 'open' || Date.now() - told < 10_000) return;
    told = Date.now();
    shell().active();
  };

  // As in a browser, these keys work everywhere: in a dialog, and where a passphrase is asked for, too.
  const sizes: Record<string, 1 | -1 | 0> = { 'Mod+Plus': 1, 'Mod+Shift+Plus': 1, 'Mod+Minus': -1, 'Mod+Shift+Minus': -1, 'Mod+0': 0 };
  const magnify = (e: KeyboardEvent) => {
    const by = sizes[keyName(e) ?? ''];
    if (by === undefined || e.defaultPrevented || zoom.now === null) return;
    e.preventDefault();
    zoom.step(by);
  };

  // The webview would otherwise open a dropped file in place of the app. What takes files has done so by now.
  const refuse = (e: DragEvent) => {
    if (e.defaultPrevented || !e.dataTransfer?.types.includes('Files')) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'none';
  };
</script>

<svelte:window onclickcapture={onlyMeant} ondragover={refuse} ondrop={refuse} onfocus={present} onkeydown={magnify} onkeydowncapture={present} onpointermovecapture={present} onpointerdowncapture={present} onwheelcapture={present} />

{#if app.phase === 'open'}
  <Main />
{:else if app.phase === 'loading' || app.phase === 'failed'}
  <Splash />
{:else}
  <Gate />
{/if}
<Dialog />
<Toasts />
