// Encryption and signature of a message being written. The settings of the identity decide until the
// user does. A message that was going to be encrypted never stops being so by itself.
import { sentences } from '$lib/util/format';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, type Address, type CryptoScheme, type Draft, type DraftAttachment, type RecipientCheck } from '$lib/ipc/client';
import { holdsQuote } from '$lib/util/quote';
import { isAddress } from '$lib/util/recipients';
import { sentence } from '$lib/util/signin';
import { SvelteMap } from 'svelte/reactivity';
import type { OpenDraft } from './draft.svelte';
import { dialogs } from './ui.svelte';

export const schemeName = (s: CryptoScheme): string => (s === 'smime' ? 'S/MIME' : 'OpenPGP');
/** What the sender needs for it. A key can be made here, a certificate comes from an authority. */
const WAIT = 250;

interface Choice { encrypt?: boolean; sign?: boolean; scheme?: CryptoScheme }

export class Protection {
  /** By address in lower case. An address that is missing has not been looked at yet. */
  checks = $state.raw<ReadonlyMap<string, RecipientCheck>>(new Map());
  failure = $state.raw<RpcError | null>(null);
  /** Addresses a key is being looked for, and those where none was found or something went wrong. */
  readonly search = new SvelteMap<string, 'looking' | { problem: string }>();
  readonly recipients = $derived.by((): Address[] => {
    const d = this.#entry.draft;
    const seen = new Set<string>();
    return [...d.to, ...d.cc, ...d.bcc].filter((a) => isAddress(a.email) && !seen.has(a.email.toLowerCase()) && seen.add(a.email.toLowerCase()));
  });
  /** Recipients known to have no key for the scheme in use. */
  readonly missing = $derived.by(() => this.without(this.#entry.draft.scheme));
  readonly notes = $derived.by(() => this.recipients.flatMap((a) => { const note = this.checks.get(a.email.toLowerCase())?.note; return note ? [{ email: a.email, note }] : []; }));

  #entry: OpenDraft;
  #call: typeof rpc;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #running: Promise<void> | null = null;
  #asked = '';
  /** Counts how often the keys have changed. An answer that was written before that is an old one, however late it comes. */
  #keys = 0;
  /**
   * Addresses the engine was asked to look for a key for. Their providers hear of that, so once is
   * enough, and `keys_changed` at the end of it must not begin it again.
   */
  readonly #sought = new Set<string>();
  /** The engine starts a message with what its identity wants. After a change of identity, that is up to us. */
  #changed = false;
  /** A signature has come along with the encryption. */
  #along = false;
  /** What the user has decided. The draft has one mark for all of it, so after it was opened again it is all or nothing. */
  #decided = { encrypt: false, sign: false, scheme: false };
  /** Files that came encrypted and may go out readable, because the user said so in this window. */
  readonly #revealed = new Set<string>();
  /** What the engine did not send without encryption, and why: it knows the subject that was hidden, and every sentence of the original. */
  #refusal = $state.raw<{ of: Draft; text: string } | null>(null);

  constructor(entry: OpenDraft, call: typeof rpc) {
    this.#entry = entry;
    this.#call = call;
    this.reset();
  }
  /** Another version of the draft is open now, with decisions of its own. */
  reset(): void {
    const all = this.#entry.draft.crypto_chosen;
    this.#decided = { encrypt: all, sign: all, scheme: all };
  }

  without(scheme: CryptoScheme): Address[] {
    return this.recipients.filter((a) => { const c = this.checks.get(a.email.toLowerCase()); return c !== undefined && !(scheme === 'smime' ? c.smime : c.pgp); });
  }
  /** Everybody has a key. */
  able(scheme: CryptoScheme): boolean {
    return this.recipients.length > 0 && this.recipients.every((a) => { const c = this.checks.get(a.email.toLowerCase()); return scheme === 'smime' ? c?.smime : c?.pgp; });
  }
  /** The user has a key of their own, which signing needs, and reading what was sent. */
  own(scheme: CryptoScheme): boolean {
    const i = this.#entry.identity;
    return (scheme === 'smime' ? i?.smime_cert : i?.pgp_key) != null;
  }
  /** It cannot be protected the way it is meant to be, for want of a key. It is not sent like this. */
  get blocked(): boolean {
    const { encrypt, sign, scheme } = this.#entry.draft;
    return (encrypt && this.missing.length > 0) || ((encrypt || sign) && !this.own(scheme));
  }
  /** It might have to be encrypted, but the recipients could not be checked, and the user has not decided. */
  get unsure(): boolean {
    const { draft, identity } = this.#entry;
    return this.failure !== null && !draft.encrypt && !this.#decided.encrypt && !!identity?.encrypt_when_possible && (this.own('open_pgp') || this.own('smime'));
  }
  /** The original was encrypted and is still part of this message, folded or as text. */
  get secret(): boolean {
    const d = this.#entry.draft;
    return d.quote_encrypted && (d.quote_html !== null || holdsQuote(d.html));
  }
  /** Something else gives away what was encrypted, as the engine has said. That is settled as soon as the message is another one. */
  get refused(): string | null {
    if (this.#refusal === null || this.#entry.draft.encrypt) return null;
    const { of, text } = this.#refusal;
    return (['subject', 'html', 'quote_html', 'attachments'] as const).every((k) => of[k] === this.#entry.draft[k]) ? text : null;
  }
  /** It may lie on a server only encrypted, and there is no key to do that with. So this device has the only copy. */
  get withheld(): boolean {
    const d = this.#entry.draft;
    return (d.encrypt || this.secret || d.attachments.some((a) => a.was_encrypted)) && !this.own(d.scheme);
  }
  /** Files that came encrypted and would go out readable: those the user has not agreed to yet, or `null` if there are none at all. */
  get revealing(): DraftAttachment[] | null {
    const d = this.#entry.draft;
    const files = d.encrypt ? [] : d.attachments.filter((a) => a.was_encrypted);
    return files.length > 0 ? files.filter((a) => !this.#revealed.has(a.id)) : null;
  }
  /** The engine did not send the message as it is, or is asked once more. */
  refuse(text: string | null): void {
    const of = this.#entry.draft;
    const revealing = text !== null && of.quote_encrypted && !of.encrypt;
    // It may be the subject, and answers do not show that.
    if (revealing) this.#entry.shown.subject = true;
    // Without a signature there is nothing else about it that could take a key.
    this.#refusal = revealing && !of.sign ? { of, text } : null;
  }
  /**
   * Why the message is not sent the way it is, or `null`. Encryption is all or nothing, and only the
   * user can decide for nothing. Recipients nobody has looked at yet are no reason: `look` goes first.
   */
  get objection(): { text: string; detail?: string; kind?: RpcError['kind'] } | null {
    const { encrypt, sign, scheme } = this.#entry.draft;
    const unknown = (what: string) => ({ text: sentences(t('compose.notSentWhy', { why: what }), sentence(this.failure?.message ?? '')), detail: this.failure?.detail, kind: this.failure?.kind });
    /** Two texts: for an address, and for a sender without one. */
    const email = this.#entry.identity?.email;
    if (encrypt) {
      if (this.missing.length > 0) return { text: t('compose.thisMessageCannotBeEncryptedFor2', { names: this.missing.map((a) => a.email).join(', ') }) };
      if (this.failure && this.recipients.some((a) => !this.checks.has(a.email.toLowerCase()))) return unknown(t('compose.theKeysOfTheRecipientsCould'));
      // The copy in Sent is encrypted as well, and somebody has to be able to read it.
      return this.own(scheme) ? null : { text: scheme === 'smime'
        ? (email ? t('compose.notSentThereIsNoCertificate', { email }) : t('compose.notSentThereIsNoCertificate2'))
        : (email ? t('compose.notSentThereIsNoKey', { email }) : t('compose.notSentThereIsNoKey2')) };
    }
    if (this.secret) return { text: t('compose.theOriginalMessageWasEncryptedA') };
    if (this.refused !== null) return { text: t('compose.notSentWhy', { why: sentence(this.refused) }) };
    if (this.unsure) return unknown(t('compose.itCouldNotBeCheckedWhether'));
    return sign && !this.own(scheme) ? { text: scheme === 'smime'
      ? (email ? t('compose.notSentThereIsNoCertificate3', { email }) : t('compose.notSentThereIsNoCertificate4'))
      : (email ? t('compose.notSentThereIsNoKey3', { email }) : t('compose.notSentThereIsNoKey4')) } : null;
  }

  /** Looks at the recipients again, once they have stopped changing. */
  refresh(why?: 'keys' | 'identity'): void {
    if (why === 'keys') this.#outdate();
    if (why === 'identity') this.#changed = true;
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => void this.look(), why === 'keys' ? 0 : WAIT);
  }
  #outdate(): void {
    this.#keys++;
    this.#asked = '';
  }
  /** When there is nothing left to look at. */
  async settled(): Promise<void> {
    if (this.#timer !== undefined || this.#running) await this.look();
  }
  async look(): Promise<void> {
    clearTimeout(this.#timer);
    this.#timer = undefined;
    // Once more if somebody was added in the meantime.
    do {
      if (this.#running) await this.#running;
      const { draft, identity } = this.#entry;
      const emails = this.recipients.map((a) => a.email);
      const asked = emails.join('\n').toLowerCase();
      const wanted = draft.encrypt || (!this.#decided.encrypt && !!identity?.encrypt_when_possible);
      const lookup = wanted && emails.some((e) => !this.#sought.has(e.toLowerCase()));
      if (emails.length === 0 || (asked === this.#asked && !lookup)) break;
      this.#running = this.#check(emails, asked, lookup).finally(() => (this.#running = null));
      await this.#running;
    } while (this.failure === null);
    this.#adjust();
  }
  async #check(emails: string[], asked: string, lookup: boolean): Promise<void> {
    const keys = this.#keys;
    try {
      const found = new Map((await this.#call('compose.check_recipients', { emails, lookup })).map((c) => [c.email.toLowerCase(), c]));
      // No word about an address is as good as no key.
      this.checks = new Map(emails.map((email) => [email.toLowerCase(), found.get(email.toLowerCase()) ?? { email, pgp: false, smime: false, verified: false, note: null }]));
      if (lookup) for (const email of emails) this.#sought.add(email.toLowerCase());
      this.#asked = keys === this.#keys ? asked : '';
      this.failure = null;
    } catch (e) {
      this.failure = RpcError.from(e);
    }
  }

  /** What follows from the settings, as far as the user has not decided. */
  #adjust(): void {
    const { draft, identity } = this.#entry;
    if (!identity) return;
    const mine = this.#decided;
    const other: CryptoScheme = draft.scheme === 'smime' ? 'open_pgp' : 'smime';
    let { encrypt, scheme, sign } = draft;
    if (!mine.scheme && this.own(other)) {
      // What everybody can read goes first. A signature alone depends on the sender only.
      const better = this.able(other) ? !this.able(scheme) || !this.own(scheme) : !this.own(scheme) && !(encrypt && this.able(scheme));
      if (better) scheme = other;
    }
    if (!encrypt && !mine.encrypt && identity.encrypt_when_possible && this.able(scheme) && this.own(scheme)) encrypt = true;
    // Without a signature nobody could tell who has encrypted it, so one comes and goes with the encryption.
    const along = encrypt && this.own(scheme);
    if (!mine.sign && (this.#changed || along !== this.#along)) sign = along || identity.sign_by_default;
    this.#along = along;
    this.#changed = false;
    // Without a key the setting is of no use. What the user asked for stays, and sending says what it takes.
    if (sign && !mine.sign && !this.own(scheme)) sign = false;
    if (encrypt !== draft.encrypt || scheme !== draft.scheme || sign !== draft.sign) this.#entry.change({ encrypt, scheme, sign });
    this.#entry.settle();
  }

  /** Asks the mail provider of each recipient for a key. */
  async find(emails: readonly string[]): Promise<void> {
    await Promise.all(emails.map(async (email) => {
      this.search.set(email, 'looking');
      try {
        const keys = await this.#call('keys.lookup', { email });
        if (keys.length > 0) this.search.delete(email);
        else this.search.set(email, { problem: t('compose.noKeyWasFound') });
      } catch (e) {
        this.search.set(email, { problem: sentence(RpcError.from(e).message) });
      }
    }));
    this.#outdate();
    await this.look();
  }
  /** Takes everybody without a key off the message. */
  dropMissing(emails: readonly string[] = this.missing.map((a) => a.email)): void {
    const { to, cc, bcc } = this.#entry.draft;
    const keep = (a: Address) => !emails.includes(a.email);
    this.#entry.change({ to: to.filter(keep), cc: cc.filter(keep), bcc: bcc.filter(keep) });
  }

  /** Without encryption, because the user wants it so. Resolves with whether that is still the case. */
  async open(): Promise<boolean> {
    if (!(await this.reveal({ confirm: t('compose.doNotEncrypt'), cancel: t('compose.keepEncrypted') }))) return false;
    this.decide({ encrypt: false });
    return true;
  }
  /** Files that came encrypted are easily overlooked. They only go out readable if the user agrees, once for each. */
  async reveal(answers: { confirm: string; cancel: string }): Promise<boolean> {
    const files = this.#entry.draft.attachments.filter((a) => a.was_encrypted && !this.#revealed.has(a.id));
    if (files.length === 0) return true;
    const names = files.map((f) => `“${f.name}”`);
    const which = names.length > 3 ? t('compose.namesAndCountMore', { names: names.slice(0, 3).join(', '), count: names.length - 3 })
      : names.length > 1 ? t('compose.namesAndLast', { names: names.slice(0, -1).join(', '), last: names.at(-1) }) : names[0];
    const count = files.length;
    const sure = await dialogs.confirm({
      title: t('compose.sendTheAttachedFilesUnencrypted', { count }),
      text: t('compose.namesCameInAnEncryptedMessage', { count, names: which }), ...answers, danger: true,
    });
    if (sure) for (const f of files) this.#revealed.add(f.id);
    return sure;
  }
  /** The user's own decision, which nothing changes from then on. */
  decide(choice: Choice): void {
    for (const what of ['encrypt', 'sign', 'scheme'] as const) if (choice[what] !== undefined) this.#decided[what] = true;
    const { draft, identity } = this.#entry;
    // The mark in the draft ends everything that happens by itself. A signature alone is no decision against encryption, which may still come.
    const crypto_chosen = draft.crypto_chosen || this.#decided.encrypt || draft.encrypt || !identity?.encrypt_when_possible;
    this.#entry.change({ ...choice, crypto_chosen });
    this.#adjust();
    void this.look();
  }
}
