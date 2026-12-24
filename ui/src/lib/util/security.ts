// What the cryptographic state of a message means, in words.
import type { Security, Warning } from '$lib/ipc/client';
import type { IconName } from '$lib/components/icons.gen';
import { sameAddress } from './address';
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
  const aside = s.problem && (s.signature === 'none' || s.signature === 'trusted') ? ` ${s.problem}` : '';
  if (s.encrypted) {
    out.push(s.decrypted
      ? { icon: 'lock', text: 'Encrypted', detail: `End-to-end encrypted with ${scheme(s)}. Only the people it was sent to can read it.${aside}`, tone: 'good' }
      : { icon: 'lock', text: 'Cannot be decrypted', detail: s.problem ?? 'The key for this message is not on this device.', tone: 'warn' });
  } else if (s.problem && s.signature === 'none') {
    out.push({ icon: 'lock', text: 'Encrypted in part', detail: s.problem, tone: 'plain' });
  }
  const who = s.signer ?? 'the sender';
  switch (s.signature) {
    case 'trusted': out.push({ icon: 'shield', text: 'Signature verified', detail: `Signed by ${who}. The message is unchanged, and ${s.scheme === 'smime' ? 'the certificate is confirmed by an authority or by you' : 'you have verified the key'}.`, tone: 'good' }); break;
    case 'valid': out.push({ icon: 'shield', text: 'Signed', detail: `Signed by ${who} and unchanged since. ${s.problem ?? `Nobody has confirmed yet that this ${s.scheme === 'smime' ? 'certificate' : 'key'} really belongs to them.`}`, tone: s.problem ? 'warn' : 'plain' }); break;
    // Genuine, and still no proof: it may be by another person, for a part of the message, or for a message to somebody else.
    case 'mismatch': out.push({ icon: 'shieldoff', text: s.signer && byAnother(s.signer, senders) ? 'Signed by someone else' : 'Signature in doubt', detail: `${s.signer ? `Signed by ${s.signer}. ` : ''}${s.problem ?? 'The signature is genuine, but it is not by the sender, or it covers only a part of the message.'}`, tone: 'warn' }); break;
    case 'invalid': out.push({ icon: 'shieldoff', text: 'Signature does not match', detail: s.problem ?? 'The message was changed after it was signed, or the signature belongs to something else.', tone: 'danger' }); break;
    // There is more than one reason: the key is not here, it was rejected, or the method is not known.
    case 'unknown_key': out.push({ icon: 'key', text: 'Signature not verified', detail: `${s.problem ?? 'The key that made this signature is not known here.'} It proves nothing so far.`, tone: 'plain' }); break;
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
  if (has('forged_sender')) return { tone: 'danger', title: 'The sender is probably forged', text: `This message says it is from ${domain}, but it was not sent by ${domain}. Do not answer it, and do not open its links or files.` };
  if (has('marked_phishing')) return { tone: 'danger', title: 'This looks like phishing', text: 'Your mail server marked it as an attempt to steal passwords or money.' };
  const fake = has('lookalike_domain');
  if (fake) {
    const real = plain(domain);
    return { tone: 'danger', title: `This is not ${fake.resembles}`, text: `It comes from ${domain}, which only looks similar.${real ? ` In plain letters it is called ${real}.` : ''}` };
  }
  const name = has('misleading_name');
  if (name) return { tone: 'danger', title: 'The name does not match the address', text: `The sender calls themselves “${name.claimed}” but writes from ${from.email}.` };
  const reply = has('reply_to_differs');
  if (reply) return { tone: 'warn', title: 'Answers go somewhere else', text: `If you reply, your message goes to ${reply.address}, not to ${from.email}.` };
  if (has('first_contact')) return { tone: 'info', title: 'First message from this sender', text: `You have not had mail from ${from.email} before.` };
  return null;
}
