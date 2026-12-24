<script lang="ts">
  // The way out of a network that lets programs out only through a proxy. It is tried before it is used:
  // through one that does not work, no mail would arrive any more.
  import Choices from '$lib/components/form/Choices.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import SecretField from '$lib/components/SecretField.svelte';
  import { rpc, RpcError, type ProxySettings } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { keepsPassword, problems, split, type ProxyInput } from '$lib/util/proxy';
  import { onDestroy, untrack } from 'svelte';
  import Waiting from './Waiting.svelte';

  /** `onsave` gets the change on its way: all accounts connect anew before it is through, and nobody has to wait for that. `works` is `false` if it is used all the same. */
  let { onclose, onsave }: { onclose: () => void; onsave: (saved: Promise<void>, works: boolean) => void } = $props();

  const before = untrack(() => app.settings.proxy);
  const first: ProxyInput = { kind: before?.kind ?? 'socks5', host: before?.host ?? '', port: before ? String(before.port) : '', username: before?.username ?? '', password: '' };
  let now = $state({ ...first });
  let login = $state(before?.username != null);
  let tried = $state(false);
  const dirty = $derived((Object.keys(first) as (keyof ProxyInput)[]).some((k) => now[k] !== first[k]) || login !== (before?.username != null));
  const wrong = $derived(tried ? problems(now, login, before) : {});
  const kept = $derived(keepsPassword(now, before));

  /** An address from a manual goes into the fields it consists of, once it is complete. */
  function take(): void {
    const parts = split(now.host);
    if (!parts) return;
    Object.assign(now, parts);
    if (parts.username) login = true;
  }
  const local = (port: number) => { Object.assign(now, { kind: 'socks5', host: '127.0.0.1', port: String(port), username: '', password: '' }); login = false; };

  let checking = $state(false);
  /** Nothing got through it. That can have other reasons, so it can be used all the same. */
  let refused = $state(false);
  /** Closing the window while it is being tried means that it is not wanted. */
  let gone = false;
  onDestroy(() => (gone = true));

  /** What was entered, or `null` if a field needs attention. */
  function entered(): ProxySettings | null {
    tried = true;
    take();
    now.host = now.host.trim();
    if (Object.keys(problems(now, login, before)).length) return null;
    // Without a password, the engine takes the stored one.
    return { kind: now.kind, host: now.host, port: Number(now.port), username: login ? now.username : null, password: login && now.password ? now.password : null };
  }
  function use(proxy: ProxySettings, works: boolean): void {
    onsave(app.save({ proxy }), works);
    now.password = '';
  }
  async function save(): Promise<boolean> {
    const proxy = entered();
    if (!proxy) return false;
    [checking, refused] = [true, false];
    try {
      await rpc('settings.try_proxy', proxy);
    } catch (e) {
      if (gone) return false;
      refused = RpcError.from(e).kind !== 'invalid';
      throw e;
    } finally {
      checking = false;
    }
    if (!gone) use(proxy, true);
    return true;
  }
  function anyway(): void {
    const proxy = entered();
    if (!proxy) return;
    use(proxy, false);
    onclose();
  }
</script>

<FormDialog title="Proxy" confirm="Check and save" {dirty} disabled={before !== null && !dirty} onsubmit={save} {onclose}>
  <Choices label="Kind of proxy" value={now.kind} options={[{ value: 'socks5', label: 'SOCKS5' }, { value: 'http', label: 'HTTP' }]} onchange={(kind) => (now.kind = kind)} />
  <div class="address" onfocusout={take}>
    <Field label="Server" bind:value={now.host} autofocus={before === null} placeholder="proxy.example.com" error={wrong.host} />
    <Field label="Port" inputmode="numeric" bind:value={now.port} placeholder={now.kind === 'socks5' ? '1080' : '8080'} error={wrong.port} />
  </div>
  <p>Tor on this computer: <button type="button" class="inline-link" onclick={() => local(9050)}>Tor, port 9050</button> or <button type="button" class="inline-link" onclick={() => local(9150)}>Tor Browser, port 9150</button>. It also looks up the names of your mail servers, so your network does not see them.</p>
  <Toggle label="The proxy needs a login" checked={login} onchange={(on) => (login = on)} />
  {#if login}
    <Field label="User name" bind:value={now.username} error={wrong.username} />
    <SecretField label="Password" autocomplete="off" bind:value={now.password} error={wrong.password}
      hint={kept ? 'Leave it empty to keep the present one.' : before?.username ? 'Enter it again: the present one was meant for another proxy.' : 'It is sent to the proxy without encryption. Use a login only with a proxy on this computer or in a network that you trust.'} />
  {/if}
  {#if checking}<Waiting text="Connecting to a mail server through it." slow="Some proxies take their time, Tor for example." />{/if}
  {#snippet extra()}{#if refused}<button type="button" class="btn" onclick={anyway}>Use it anyway</button>{/if}{/snippet}
</FormDialog>

<style>
  .address { display: grid; grid-template-columns: minmax(0, 1fr) 110px; gap: 12px; align-items: start; }
  p { font-size: 12.5px; line-height: 1.5; color: var(--text-3); }
</style>
