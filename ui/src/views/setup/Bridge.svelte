<script lang="ts">
  // Proton Mail. Its mail comes through a program on this computer, which is looked for at once. When it runs,
  // address and password are all that is needed; when it does not, the page waits for it.
  import Password from '$lib/components/account/Password.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { openLink } from '$lib/state/links';
  import { INBOX, router } from '$lib/state/router.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { DOWNLOAD } from '$lib/util/bridge';
  import { fingerprintLines } from '$lib/util/certificate';
  import { tlsNames } from '$lib/util/servers';
  import { sentence, type Secrets } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Step from './Step.svelte';
  import Way from './Way.svelte';

  let { setup, secrets = $bindable() }: { setup: Setup; secrets: Secrets } = $props();

  /** How often to look again while Bridge is not there. */
  const EVERY = 3000;
  const found = $derived(setup.bridge);
  const running = $derived(setup.bridged);
  /** It hands out mail, but nobody takes any for sending. */
  const half = $derived(running ? null : (found?.imap ?? null));
  const other = $derived(found?.other ?? null);
  const certificate = $derived(setup.acceptsBridge ? (found?.certificate ?? null) : null);
  const note = $derived(setup.note);
  const once = 'If the address is right as it is, sign in once more.';
  const wrong = 'A port is a number from 1 to 65535.';
  let shown = $state(false);
  let asked = $state(false);
  const typing = $derived(asked || half !== null || setup.ports.imap !== '' || setup.ports.smtp !== '');
  let ports = $state<HTMLElement>();

  $effect(() => {
    if (running) return;
    const timer = setInterval(() => void setup.look(), EVERY);
    return () => clearInterval(timer);
  });

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    if (running) void setup.submit(secrets);
    else void setup.look();
  }
  async function askPorts(): Promise<void> {
    asked = true;
    await tick();
    ports?.querySelector('input')?.focus();
  }
</script>

<Step title="Set up Proton Mail" lead="Proton encrypts mail in its own way. Its program Proton Mail Bridge makes it readable for Postrider, on this computer." onback={() => setup.back()}
  part={running ? 'running' : found ? 'missing' : 'looking'} form={running !== null && setup.email === null}>
  <form novalidate onsubmit={submit}>
    {#if running}
      <div class="there">
        <p role="status"><Icon name="check" size={16} /><span>Proton Mail Bridge is running on this computer.</span></p>
        {#if certificate}
          <p class="small">It has made its certificate itself. When you sign in, Postrider accepts exactly this one, and only on this computer.
            <button type="button" class="link" aria-expanded={shown} onclick={() => (shown = !shown)}>{shown ? 'Hide details' : 'Details'}</button></p>
          {#if shown}
            <dl class="selectable">
              <dt>Receiving</dt><dd>127.0.0.1, port {running.imap.port}, {tlsNames[running.imap.tls]}</dd>
              <dt>Sending</dt><dd>127.0.0.1, port {running.smtp.port}, {tlsNames[running.smtp.tls]}</dd>
              <dt>Fingerprint</dt><dd class="mono" title="SHA-256">{#each fingerprintLines(certificate.sha256) as line, i (i)}<span>{line}</span>{/each}</dd>
            </dl>
          {/if}
        {/if}
      </div>
      {#if setup.problem?.at === null}<Refusal problem={setup.problem} />{/if}
      <Field label="Email address" inputmode="email" autocomplete="email" placeholder="name@proton.me" disabled={setup.busy} value={setup.typed} onchange={(v) => setup.setAddress(v)}
        error={note === null ? null : note.type === 'invalid' ? 'Enter the whole address, like name@proton.me.' : note.type === 'exists' ? 'You have already added this account.'
          : note.type === 'meant' ? `Did you mean ${note.email}? ${once}` : `${note.domain} has no ending, like .com. ${once}`} />
      {#if note?.type === 'exists'}
        {const { account } = $derived(note)}
        <div><button type="button" class="btn" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>Open its inbox</button></div>
      {:else if note?.type === 'meant'}
        {const { email } = $derived(note)}
        <div><button type="button" class="btn" onclick={() => { setup.setAddress(email); void setup.submit(secrets); }}>Yes, use that</button></div>
      {/if}
      <Password label="Password from Bridge" bind:value={secrets.password} problem={setup.problem} autofocus disabled={setup.busy}
        hint="It is not the password of your Proton account. In Bridge, choose your account: it is under “Mailbox details”." />
      {#if setup.busy}<Waiting text="Connecting to Proton Mail Bridge." slow="This takes longer than usual. Bridge may still be starting." />{/if}
      <div class="buttons">
        <button class="btn primary" disabled={setup.busy}>{setup.busy ? 'Signing in…' : 'Sign in'}</button>
        {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>Cancel</button>{/if}
      </div>
    {:else if !found}
      <Waiting text="Looking for Proton Mail Bridge on this computer." />
    {:else}
      <div role="status"><Notice icon="info">
        {#if setup.bridgeError}<b>Postrider could not look for Proton Mail Bridge.</b> {sentence(setup.bridgeError.message)}
        {:else if half}<b>Proton Mail Bridge is running, but its port for sending was not found.</b> Bridge shows it under “Mailbox details”, next to SMTP. Enter it here.
        {:else if other}<b>{other.name ?? 'Another program'} answers on port {other.port}, and not Proton Mail Bridge.</b> Start Bridge, or enter the ports that it shows under “Mailbox details”.
        {:else}<b>Proton Mail Bridge is not running on this computer.</b> Start it and sign in there. This page then goes on by itself.{/if}
      </Notice></div>
      {#if !half}<p>Bridge is a program from Proton. It comes with the paid plans.</p>{/if}
      {#if typing}
        <div class="ports" bind:this={ports}>
          <Field label="IMAP port" inputmode="numeric" placeholder="1143" value={setup.ports.imap} error={setup.badPorts.imap ? wrong : null} onchange={(imap) => setup.setPorts({ ...setup.ports, imap })} />
          <Field label="SMTP port" inputmode="numeric" placeholder="1025" value={setup.ports.smtp} error={setup.badPorts.smtp ? wrong : null} onchange={(smtp) => setup.setPorts({ ...setup.ports, smtp })} />
        </div>
      {/if}
      <div class="buttons">
        {#if !half}<button type="button" class="btn primary" onclick={() => openLink(DOWNLOAD)}><Icon name="external" size={15} />Get Proton Mail Bridge</button>{/if}
        <button class={['btn', { primary: half }]}>Look again</button>
        {#if !typing}<button type="button" class="btn quiet" onclick={askPorts}>Bridge uses other ports</button>{/if}
      </div>
    {/if}
  </form>

  <section><Way title="Choose the servers yourself" note="For another program, or for settings that are not usual." disabled={setup.busy} onclick={() => setup.byHand()} /></section>
</Step>

<style>
  form { display: grid; gap: 14px; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .there { display: grid; gap: 6px; padding: 12px 14px; border-radius: var(--r-2); background: var(--sunken); }
  .there p[role] { display: flex; align-items: flex-start; gap: 8px; color: var(--text); font-weight: 600; }
  .there p[role] > :global(svg) { flex: none; margin-top: 3px; color: var(--accent); }
  .small { font-size: 12.5px; }
  .link { color: var(--accent); font-weight: 600; }
  .link:hover { text-decoration: underline; }
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 5px 16px; margin: 4px 0 0; font-size: 12.5px; }
  dt { color: var(--text-2); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .mono { font: 12px/1.6 var(--mono); }
  .mono span { display: block; }
  .ports { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  section { display: grid; margin-top: 6px; padding-top: 10px; border-top: 1px solid var(--line); }
</style>
