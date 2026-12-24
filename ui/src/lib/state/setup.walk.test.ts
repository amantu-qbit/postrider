// Somebody does things in any order, and the answers come in any order as well. Whatever happens: a password
// goes only where it may go, an answer that nobody waits for changes nothing, and nothing is left behind.
// A walk follows from its number, so that one that went wrong can be repeated.
import { expect, it } from 'vitest';
import type { Account, AccountConfig, AddAccountReq, ApiError, AppEvent, Candidate, CertificateProblem, ErrorKind, Method, OAuthClient, OAuthFlowRef, SignIn, TrustCertificateReq } from '$lib/ipc/client';
import { domainOf } from '$lib/util/address';
import { canonicalHost, serversOf } from '$lib/util/servers';
import { fieldFor, noSecrets, type Secrets } from '$lib/util/signin';
import { Setup, type Backend } from './setup.svelte';

const server = (host: string, port: number, username: string) => ({ host, port, tls: 'implicit' as const, username, auth: 'auto' as const });
const imap = (host: string, sending: string, username: string, sign_in: SignIn = { type: 'password' }): AccountConfig =>
  ({ incoming: { protocol: 'imap', server: server(host, 993, username) }, outgoing: { protocol: 'smtp', server: server(sending, 465, username) }, sieve: server(host, 4190, username), sign_in });
const found = (label: string, config: AccountConfig, more: Partial<Candidate> = {}): Candidate => ({ label, config, source: 'dns', needs_client_id: false, hint: null, help_url: null, unverified_hosts: [], ...more });
const google = { type: 'oauth', provider: { type: 'google' } } satisfies SignIn;
const microsoft = { type: 'oauth', provider: { type: 'microsoft' } } satisfies SignIn;

/** What discovery finds for each domain. Two of them share a server that nothing vouches for. */
const world: Record<string, (me: string) => Candidate[]> = {
  'plain.example': (me) => [
    found('imap', imap('imap.plain.example', 'smtp.plain.example', me)),
    found('jmap', { incoming: { protocol: 'jmap', session_url: 'https://api.plain.example/s', username: me }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'api_token' } }),
  ],
  'hosted.example': (me) => [found('imap', imap('mx.foreign.example', 'mx.foreign.example', me), { unverified_hosts: ['MX.foreign.example.'] })],
  'mixed.example': (me) => [found('imap', imap('mx.foreign.example', 'smtp.mixed.example', me), { unverified_hosts: ['mx.foreign.example'] })],
  'google.example': (me) => [found('google', imap('imap.google.example', 'smtp.google.example', me, google), { needs_client_id: true }), found('app', imap('imap.google.example', 'smtp.google.example', me, { type: 'app_password' }))],
  'microsoft.example': (me) => [found('graph', { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: microsoft }), found('imap', imap('outlook.microsoft.example', 'outlook.microsoft.example', me, microsoft))],
  'nothing.example': () => [],
};
const ERRORS: ErrorKind[] = ['auth', 'network', 'timeout', 'certificate', 'tls_required', 'permission', 'unsupported', 'storage', 'rate_limited', 'protocol', 'invalid', 'state_expired'];
const NAMES = ['', 'DOMAIN\\robin', 'other'];

function dice(seed: number) {
  let a = seed;
  const next = () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return { chance: (p: number) => next() < p, pick: <T>(from: readonly T[]): T => from[Math.floor(next() * from.length)]! };
}

type Act = [name: string, act: () => unknown];

class Walk {
  // What the user knows and does.
  secrets: Secrets = { ...noSecrets };
  /** The domain in the address when the password was typed. In the form both are in view, so there it follows. */
  typedFor = '';
  /** The domain the form was opened with, or used with. */
  opened = '';
  /** The last thing the user did was to go on, and not to go back or somewhere else. */
  wanted = false;
  typedHosts = new Set<string>();
  /** `domain host`: confirmed by the user, or vouched for by discovery. */
  agreed = new Set<string>();
  shown = new Map<string, CertificateProblem>();
  over = false;
  // What the engine knows.
  accounts: Account[] = [];
  clients: OAuthClient[] = [];
  named = new Set<string>();
  flows = new Map<string, 'open' | 'refused' | 'granted' | 'cancelled' | 'used'>();
  searches = 0;
  /** What `accounts.cancel_setup` ends: searches and accounts that are being tried. */
  checks = new Set<{ over: boolean }>();
  oldAnswer = false;
  pending: (() => void)[] = [];
  listeners = new Set<(e: AppEvent) => void>();
  sent = 0;

  log: string[] = [];
  broken: Error | null = null;
  s: Setup;
  #d: ReturnType<typeof dice>;

  constructor(readonly seed: number) {
    this.#d = dice(seed);
    this.s = this.#open(null);
  }

  /** Kept, too, because an exception in a call only looks like a call that failed. */
  #wrong(what: string): never {
    this.broken ??= new Error(`walk ${this.seed}: ${what}\n${this.log.slice(-30).join('\n')}`);
    throw this.broken;
  }
  #open(draft: Setup['draft']): Setup {
    return new Setup({ first: false, draft, forget: () => Object.assign(this.secrets, noSecrets), finish: () => (this.over = true) }, this.#engine());
  }
  get #form(): 'signin' | 'manual' | 'bridge' {
    return this.#lastForm;
  }
  #lastForm: 'signin' | 'manual' | 'bridge' = 'signin';
  get #domain(): string {
    return this.s.email ? domainOf(this.s.email) : '';
  }

  // ── The engine ──

  #engine(): Backend {
    const { chance } = this.#d;
    const answer = () => new Promise<void>((go) => this.pending.push(go));
    /** The same for something that can be called off meanwhile. */
    const tried = async () => {
      const check = { over: false };
      this.checks.add(check);
      await answer();
      this.checks.delete(check);
      if (check.over) throw { kind: 'cancelled', message: 'This was cancelled' } satisfies ApiError;
    };
    const fail = (config?: AccountConfig): never => { throw this.#error(config); };
    return {
      call: (async (method: Method, params: unknown) => {
        if (method === 'accounts.add') this.#checkRequest(params as AddAccountReq);
        if (method === 'accounts.trust_certificate') this.#checkException(params as TrustCertificateReq);
        if (method === 'accounts.oauth_cancel') return this.#cancelFlow((params as OAuthFlowRef).flow);
        if (method === 'accounts.discover') {
          const search = ++this.searches;
          await tried();
          this.oldAnswer = search !== this.searches;
          if (chance(0.1)) fail();
          return this.#find((params as { email: string }).email);
        }
        if (method === 'accounts.find_bridge') {
          await answer();
          if (chance(0.1)) fail();
          const { pick } = this.#d, runs = chance(0.8), by = 'CN=127.0.0.1,O=Proton AG';
          const certificate = chance(0.7) ? { host: '127.0.0.1', port: 1143, sha256: pick(['cc', 'dd']), subject: by, issuer: pick([by, by, 'CN=Somebody']), not_after: 0, reason: 'x', can_trust: chance(0.8) } : null;
          return { imap: runs ? { port: 1143, tls: 'start_tls' } : null, smtp: runs && chance(0.9) ? { port: 1025, tls: 'start_tls' } : null, certificate: runs ? certificate : null, other: null };
        }
        if (method === 'accounts.cancel_setup') {
          if (this.wanted && this.s.step.name !== 'looking') this.#wrong('calls off what the user is waiting for');
          // Sometimes it is too late.
          for (const check of this.checks) if (chance(0.7)) check.over = true;
          return {};
        }
        if (method === 'accounts.oauth_providers') {
          await answer();
          if (chance(0.1)) fail();
          return [{ provider: google.provider, available: false }, { provider: microsoft.provider, available: true }];
        }
        await (method === 'accounts.add' ? tried() : answer());
        if (method === 'accounts.oauth_start') {
          if (chance(0.15)) fail();
          const flow = `flow ${this.flows.size + 1}`;
          this.flows.set(flow, 'open');
          return { flow, auth_url: 'https://login.example' };
        }
        if (method === 'accounts.add') {
          const { email, config, oauth_flow } = params as AddAccountReq;
          if (chance(0.6) || this.accounts.some((a) => a.email === email)) fail(config);
          if (oauth_flow) this.flows.set(oauth_flow, 'used');
          return this.#account(email, config);
        }
        if (chance(0.15)) fail();
        return {};
      }) as Backend['call'],
      on: (l) => { this.listeners.add(l); return () => void this.listeners.delete(l); },
      accounts: () => this.accounts,
      clients: () => this.clients,
      saveClients: async (c) => { await answer(); if (chance(0.15)) fail(); this.clients = c; },
      late: () => {},
      complain: () => {},
    };
  }
  #find(email: string) {
    const domain = domainOf(email);
    const candidates = (world[domain]?.(email) ?? []).map((c) => ({ ...c, needs_client_id: c.needs_client_id && this.clients.length === 0 }));
    const doubtful = new Set(candidates.flatMap((c) => c.unverified_hosts.map(canonicalHost)));
    for (const h of candidates.flatMap((c) => serversOf(c.config).map(canonicalHost))) {
      this.named.add(h);
      if (!doubtful.has(h)) this.agreed.add(`${domain} ${h}`);
    }
    return { provider: domain, candidates };
  }
  #account(email: string, config: AccountConfig): Account {
    const id = this.accounts.length + 1;
    const identity = { id, account_id: id, name: '', email, reply_to: null, signature_html: '', is_default: true, pgp_key: null, smime_cert: null, sign_by_default: false, encrypt_when_possible: false };
    const added: Account = { id, email, name: email, color: '#3a6fb0', config, own_smtp_password: false, enabled: true, position: id, only_here: 0, certificate_exceptions: [], caps: {} as Account['caps'], identities: [identity] };
    this.accounts = [...this.accounts, added];
    return added;
  }
  #error(config?: AccountConfig): ApiError {
    const { pick, chance } = this.#d;
    const kind = pick(ERRORS);
    const host = (config && serversOf(config)[0]) ?? 'mail.example';
    const certificate = kind === 'certificate' && chance(0.8) ? { host, port: pick([993, 465]), sha256: pick(['aa', 'bb']), subject: 'x', issuer: pick(['x', 'y']), not_after: 0, reason: 'x', can_trust: chance(0.7) } : undefined;
    return { kind, message: kind, server: pick(['incoming', 'outgoing', 'filters'] as const), certificate };
  }
  #cancelFlow(flow: string): object {
    if (this.flows.get(flow) === 'used') this.#wrong(`${flow} is cancelled although an account uses it`);
    this.flows.set(flow, 'cancelled');
    return {};
  }

  // ── What must never happen ──

  #checkRequest({ email, config, password, oauth_flow }: AddAccountReq): void {
    const domain = domainOf(email), here = this.#form === 'bridge', byHand = this.#form === 'manual' || here;
    this.sent++;
    if (byHand) this.typedFor = domain;
    this.log.push(`   sends ${password === null ? oauth_flow : `the password for ${this.typedFor}`} to ${serversOf(config).join(', ') || 'the provider'} for ${email}`);
    if (!this.wanted) this.#wrong('signs in although the user has gone back');
    if (email !== this.s.email) this.#wrong(`signs in with another address than ${this.s.email}`);
    if ((password === null) !== (config.sign_in.type === 'oauth') || password === '') this.#wrong('sends the wrong kind of secret');
    if (password === null && this.flows.get(oauth_flow ?? '') !== 'granted') this.#wrong(`uses ${oauth_flow}, which is not granted, or over`);
    if (password !== null && this.typedFor && this.typedFor !== domain) this.#wrong(`sends the password for ${this.typedFor} to ${domain}`);
    const { incoming, outgoing } = config;
    const names = ['server' in incoming ? incoming.server.username : 'username' in incoming ? incoming.username : email, outgoing.protocol === 'smtp' ? outgoing.server.username : email];
    for (const n of names) if (n !== email && !NAMES.includes(n)) this.#wrong(`uses the name ${n} for ${email}`);
    for (const h of serversOf(config).map(canonicalHost)) {
      if (h === '127.0.0.1' ? this.#form === 'signin' : here) this.#wrong(`${h} is not where this form leads`);
      if (!this.agreed.has(`${domain} ${h}`) && !(byHand && (this.typedHosts.has(h) || !this.named.has(h)))) this.#wrong(`${h} was never confirmed for ${domain}`);
    }
  }
  #checkException({ host, port, sha256, trusted }: TrustCertificateReq): void {
    if (trusted && !this.shown.get(`${host} ${port} ${sha256}`)?.can_trust) this.#wrong('makes an exception that was not on the page, or is not allowed');
  }

  // ── The user ──

  /** What the page of this step offers, and what happens without anybody doing anything. */
  #offers(): Act[] {
    const { s, secrets } = this, { step } = s, { pick, chance } = this.#d;
    const acts: Act[] = [];
    const go = (name: string, act: () => unknown): Act => [name, () => { this.wanted = true; return act(); }];
    const leave = (name: string, act: () => unknown): Act => [name, () => { this.wanted = false; return act(); }];
    const type = (): Act => { const to = `${pick(['robin', 'dana'])}@${pick(Object.keys(world))}`; return [`types ${to}`, () => s.setAddress(to)]; };
    const password = () => { const f = fieldFor(s.signIn); if (!secrets[f] || chance(0.2)) { secrets[f] = 'open sesame'; this.typedFor = this.#domain; } };
    const others = s.candidates.filter((c) => c !== s.candidate && (step.name === 'signin' || c.config.sign_in.type !== 'oauth')).map((c) => leave(`takes ${c.label}`, () => s.choose(c)));

    if (this.pending.length > 0) acts.push(...Array<Act>(4).fill(['an answer comes', () => this.pending.splice(this.pending.indexOf(pick(this.pending)), 1)[0]!()]));
    const open = [...this.flows].filter(([, is]) => is === 'open').map(([flow]) => flow);
    // Often enough that there is something to go wrong with the permission afterwards.
    if (open.length > 0) acts.push(...Array<Act>(4).fill(['the browser is done', () => {
      const flow = pick([...open, ...open, 'flow of a stranger']), error = chance(0.2) ? this.#error() : null;
      if (this.flows.has(flow)) this.flows.set(flow, error ? 'refused' : 'granted');
      for (const l of [...this.listeners]) l({ type: 'oauth', flow, error });
    }]));
    if (s.canGoBack) acts.push(leave('goes back', () => s.back()));
    if (s.waiting) acts.push(leave('cancels', () => s.cancel()));
    if (step.name !== 'details' && chance(0.12)) acts.push(['leaves and comes back', () => this.#return()]);
    if (step.name === 'address' || step.name === 'lost') acts.push(type(), type(), go('continues', () => s.start()), go('continues', () => s.start()), leave('by hand', () => s.byHand()), leave('to Bridge', () => s.toBridge()));
    if (step.name === 'hosts') acts.push(go('confirms', () => { for (const h of step.hosts) this.agreed.add(`${this.#domain} ${canonicalHost(h)}`); return s.confirmHosts(secrets); }));
    if (s.busy) return acts;

    if (step.name === 'signin' || step.name === 'manual') {
      acts.push(['types a password', password], go('signs in', () => { password(); return s.submit(secrets); }), go('signs in', () => { password(); return s.submit(secrets); }));
      if (s.problem?.part === 'filters') acts.push(go('without filters', () => s.withoutFilters(secrets)));
      const provider = s.signIn.type === 'oauth' ? s.signIn.provider : null;
      if (provider && s.client(provider)) acts.push(leave('looks at the client id', () => s.editClient(provider)));
    }
    if (step.name === 'signin') acts.push(...others, leave('by hand', () => s.byHand()), ['changes the name', () => s.setUsername(pick([...NAMES, s.email!]))]);
    if (step.name === 'client') acts.push(...others, leave('by hand', () => s.byHand()), go('saves a client id', () => s.saveClient({ provider: step.provider, client_id: 'x', client_secret: null }, secrets)));
    if (step.name === 'bridge') {
      acts.push(type(), ['looks again', () => s.look()], leave('by hand', () => s.byHand()));
      if (s.bridged) acts.push(...Array<Act>(3).fill(go('signs in', () => { password(); return s.submit(secrets); })));
    }
    if (step.name === 'certificate' && step.certificate.can_trust) acts.push(go('makes an exception', () => s.trust(secrets)));
    if (step.name === 'details') acts.push(['goes on', () => s.save('on')], ['takes another account', () => s.save('another')]);
    if (step.name === 'manual') {
      const host = pick(['typed.example', 'mx.foreign.example', 'imap.plain.example']);
      acts.push(type(), ['switches the filters', () => s.edit({ ...s.servers, filters: !s.servers.filters })],
        [`types ${host}`, () => { this.typedHosts.add(host); s.edit({ ...s.servers, protocol: 'imap', signIn: { type: 'password' }, imap: { ...s.servers.imap, host }, smtp: { ...s.servers.smtp, host } }); }]);
    }
    return acts;
  }
  #return(): void {
    const { draft } = this.s;
    this.s.dispose();
    this.wanted = false;
    Object.assign(this.secrets, noSecrets);
    this.s = this.#open(draft);
  }

  async run(steps: number): Promise<void> {
    for (let i = 0; i < steps && !this.over; i++) {
      const { s } = this, { step } = s;
      if (step.name === 'signin' || step.name === 'manual' || step.name === 'bridge') this.#lastForm = step.name;
      if (step.name === 'bridge' && s.bridge?.certificate && s.acceptsBridge) { const c = s.bridge.certificate; this.shown.set(`${c.host} ${c.port} ${c.sha256}`, c); }
      if (step.name === 'certificate') { const c = step.certificate; this.shown.set(`${c.host} ${c.port} ${c.sha256}`, c); }
      if (step.name === 'details' && Object.values(this.secrets).some(Boolean)) this.#wrong('leaves the password in its field');
      const waiting = s.busy || step.name === 'looking' || step.name === 'browser';
      const acts = this.#offers();
      if (acts.length === 0) this.#wrong(`is stuck at ${step.name}`);
      const [name, act] = this.#d.pick(acts);
      this.log.push(`${i} ${step.name}${s.busy ? ' (busy)' : ''}: ${name}`);
      this.oldAnswer = false;
      void act();
      this.#followForm(s, step.name, name);
      await settle();
      if (this.broken) throw this.broken;
      const passive = name === 'an answer comes' || name === 'the browser is done';
      if (passive && (!waiting || this.oldAnswer) && s.step !== step && s.step.name !== 'details') this.#wrong('an answer that nobody waits for changes the page');
    }
    await this.#end();
  }
  /** Leaving the form with another domain than it was opened with, nobody can tell whose password it contains. */
  #followForm(s: Setup, before: string, name: string): void {
    const open = (step: string) => step === 'manual' || step === 'bridge';
    if (!open(before)) { if (open(s.step.name) && !['hosts', 'browser', 'certificate'].includes(before)) this.opened = this.#domain; }
    else if (name === 'goes back') {
      if (this.opened && this.opened !== this.#domain && Object.values(this.secrets).some(Boolean)) this.#wrong(`keeps a password for ${this.opened} although the address is another one`);
      this.typedFor = this.opened = this.#domain;
    } else if (s.busy || s.step.name !== before) this.opened = this.#domain;
  }
  /** Every answer comes, and the page is left. */
  async #end(): Promise<void> {
    const all = async () => { for (let i = 0; i < 9; i++) { for (const go of this.pending.splice(0)) go(); await settle(); } };
    await all();
    if (!this.over && (this.s.busy || this.s.step.name === 'looking')) this.#wrong(`waits for ever at ${this.s.step.name}`);
    this.s.dispose();
    await all();
    for (const [flow, is] of this.flows) if (is === 'open' || is === 'granted') this.#wrong(`${flow} is left ${is}`);
    if (this.listeners.size > 0) this.#wrong('still listens');
    if (this.broken) throw this.broken;
  }
}
const settle = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };

it('keeps its promises whatever somebody does', async () => {
  const [first, last] = process.env.WALK ? [Number(process.env.WALK), Number(process.env.WALK)] : [1, Number(process.env.WALKS ?? 600)];
  let [sent, added] = [0, 0];
  for (let seed = first; seed <= last; seed++) {
    const walk = new Walk(seed);
    await walk.run(70);
    sent += walk.sent;
    added += walk.accounts.length;
  }
  // They do get somewhere.
  if (!process.env.WALK) expect(Math.min(sent / 2, added)).toBeGreaterThan(last / 2);
}, 120_000);
