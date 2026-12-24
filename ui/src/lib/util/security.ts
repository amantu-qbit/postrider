// What the cryptographic state of a message means, in words.
import { t } from '$lib/i18n/i18n.svelte';
import type { Security, Warning } from '$lib/ipc/client';
import type { IconName } from '$lib/components/icons.gen';
import { engine } from '$lib/i18n/engine';
import { sameAddress } from './address';
import { sentences } from './format';
import { visible } from './visible';

export interface Badge { icon: IconName; text: string; detail: string; tone: 'good' | 'plain' | 'warn' | 'danger' }

const scheme = (s: Security) => (s.scheme === 'smime' ? 'S/MIME' : 'OpenPGP');
/** The signer comes as `Mallory <m@evil.example>`, or as one of the two. */
const byAnother = (signer: string, senders: readonly string[]) => {
  const address = /<([^<>]+)>\s*$/.exec(signer)?.[1] ?? signer;
  return !senders.some((a) => sameAddress(a, address));
};

/**
 * The badges next to the sender. Encryption and signature are separate facts, but the engine has one sentence for what
 * is wrong with either. It is about the signature if there is one that proves less than it could.
 * `senders` are the addresses the message says it is from.
 */
export function badges(s: Security, senders: readonly string[]): Badge[] {
  const out: Badge[] = [];
  const problem = s.problem && engine(s.problem);
  const aside = s.problem && (s.signature === 'none' || s.signature === 'trusted') && problem;
  if (s.encrypted) {
    out.push(s.decrypted
      ? { icon: 'lock', text: t('message.encrypted'), detail: sentences(t('message.endToEndEncryptedWithScheme', { scheme: scheme(s) }), aside), tone: 'good' }
      : { icon: 'lock', text: t('message.cannotBeDecrypted'), detail: problem ?? t('message.theKeyForThisMessageIs'), tone: 'warn' });
  } else if (s.problem && s.signature === 'none') {
    out.push({ icon: 'lock', text: t('message.encryptedInPart'), detail: problem!, tone: 'plain' });
  }
  const who = s.signer ?? t('message.theSender');
  const smime = s.scheme === 'smime';
  switch (s.signature) {
    case 'trusted': out.push({ icon: 'shield', text: t('message.signatureVerified'), detail: smime ? t('message.signedByWhoTheMessageIs', { who }) : t('message.signedByWhoTheMessageIs2', { who }), tone: 'good' }); break;
    case 'valid': out.push({ icon: 'shield', text: t('message.signed'), detail: sentences(t('message.signedByWhoAndUnchangedSince', { who }), problem ?? (smime ? t('message.nobodyHasConfirmedYetThatThis') : t('message.nobodyHasConfirmedYetThatThis2'))), tone: s.problem ? 'warn' : 'plain' }); break;
    // Genuine, and still no proof: it may be by another person, for a part of the message, or for a message to somebody else.
    case 'mismatch': out.push({ icon: 'shieldoff', text: s.signer && byAnother(s.signer, senders) ? t('message.signedBySomeoneElse') : t('message.signatureInDoubt'), detail: sentences(s.signer && t('message.signedByWho', { who: s.signer }), problem ?? t('message.theSignatureIsGenuineButIt')), tone: 'warn' }); break;
    case 'invalid': out.push({ icon: 'shieldoff', text: t('message.signatureDoesNotMatch'), detail: problem ?? t('message.theMessageWasChangedAfterIt'), tone: 'danger' }); break;
    // There is more than one reason: the key is not here, it was rejected, or the method is not known.
    case 'unknown_key': out.push({ icon: 'key', text: t('message.signatureNotVerified'), detail: sentences(problem ?? t('message.theKeyThatMadeThisSignature'), t('message.itProvesNothingSoFar')), tone: 'plain' }); break;
  }
  return out;
}

/** When a genuine signature was made, if that is far from the date the message bears: only the signature is protected. */
export function signedElsewhen(s: Security, date: number): number | null {
  if (s.signed_at === null || (s.signature !== 'trusted' && s.signature !== 'valid')) return null;
  return Math.abs(s.signed_at - date) > 24 * 3600 ? s.signed_at : null;
}

export interface Caution { tone: 'warn' | 'danger' | 'info'; title: string; text: string }

/** How a domain is written in plain letters, if it is not: a Cyrillic “а” looks exactly like the Latin one. */
function plain(domain: string): string | null {
  try {
    const host = new URL(`http://${domain}`).hostname;
    return /[^\x20-\x7e]/.test(domain) ? host : null;
  } catch {
    return null;
  }
}

/** At most one caution per message, the most serious: a wall of warnings is a wall nobody reads. */
export function caution(warnings: readonly Warning[], sender: { name: string | null; email: string }): Caution | null {
  const has = <T extends Warning['type']>(type: T) => warnings.find((w): w is Extract<Warning, { type: T }> => w.type === type);
  const from = { name: sender.name, email: visible(sender.email) };
  const domain = from.email.slice(from.email.lastIndexOf('@') + 1);
  if (has('forged_sender')) return { tone: 'danger', title: t('message.theSenderIsProbablyForged'), text: t('message.thisMessageSaysItIsFrom', { domain }) };
  if (has('marked_phishing')) return { tone: 'danger', title: t('message.thisLooksLikePhishing'), text: t('message.yourMailServerMarkedItAs') };
  const fake = has('lookalike_domain');
  if (fake) {
    const real = plain(domain);
    return { tone: 'danger', title: t('message.thisIsNotResembles', { resembles: fake.resembles }), text: sentences(t('message.itComesFromDomainWhichOnly', { domain }), real && t('message.inPlainLettersItIsCalled', { name: real })) };
  }
  const name = has('misleading_name');
  if (name) return { tone: 'danger', title: t('message.theNameDoesNotMatchThe'), text: t('message.theSenderCallsThemselvesClaimedBut', { claimed: name.claimed, email: from.email }) };
  const reply = has('reply_to_differs');
  if (reply) return { tone: 'warn', title: t('message.answersGoSomewhereElse'), text: t('message.ifYouReplyYourMessageGoes', { address: reply.address, email: from.email }) };
  if (has('first_contact')) return { tone: 'info', title: t('message.firstMessageFromThisSender'), text: t('message.youHaveNotHadMailFrom', { email: from.email }) };
  return null;
}
