// Reading the address someone wants to set up, and what it says about its owner.

/** The address in what was typed or pasted, also from `Robin <robin@okafor.example>`. `null` if there is none. */
export function readAddress(text: string): string | null {
  const inner = /<([^<>]+)>\s*$/.exec(text)?.[1] ?? text;
  const [, local, domain] = /^\s*(?:mailto:)?([^\s@<>,;:]+)@([^\s@<>,;:/]+?)\.?\s*$/i.exec(inner) ?? [];
  if (!local || !domain || !/^[^.]+(?:\.[^.]+)*$/.test(domain)) return null;
  return `${local}@${domain.toLowerCase()}`;
}
/** A whole address and nothing else. Whoever writes to `robin@nas` is asked whether the end is missing; here it is taken as it is. */
export const isAddress = (s: string): boolean => /^[^\s@,;:<>()"]+@[^\s@,;:<>()".]+(\.[^\s@,;:<>()".]+)*$/.test(s);
/** `robin@nas` exists in some homes and offices. Far more often the end of the address is missing. */
export const isShort = (email: string): boolean => !/\.|^localhost$/.test(domainOf(email));

export const domainOf = (email: string): string => email.slice(email.lastIndexOf('@') + 1).toLowerCase();

/** Domains are the same in any case, and no provider in use tells local parts apart by it. */
export const sameAddress = (a: string, b: string): boolean => a.trim().toLowerCase() === b.trim().toLowerCase();

const COMMON = ['gmail.com', 'googlemail.com', 'outlook.com', 'hotmail.com', 'yahoo.com', 'icloud.com', 'fastmail.com', 'protonmail.com'];
/** Real ones that are a single letter away from a common one. */
const GENUINE = new Set(['mail.com', 'email.com', 'ymail.com', 'cloud.com']);

/** One letter missing, added, wrong, or two of them swapped. */
function slip(a: string, b: string): boolean {
  if (a === b || Math.abs(a.length - b.length) > 1) return false;
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  if (a.length < b.length) return a.slice(i) === b.slice(i + 1);
  if (a.length > b.length) return a.slice(i + 1) === b.slice(i);
  return a.slice(i + 1) === b.slice(i + 1) || (a[i] === b[i + 1] && a[i + 1] === b[i] && a.slice(i + 2) === b.slice(i + 2));
}

/**
 * The well-known domain that was probably meant, e.g. `gmail.com` for `gmial.com` or `gmail`. Some of
 * these slips are registered by people who wait for passwords, so it is worth a question before one is entered.
 */
export function meantDomain(domain: string): string | null {
  const d = domain.toLowerCase();
  if (COMMON.includes(d) || GENUINE.has(d)) return null;
  return COMMON.find((c) => slip(d, c) || c === `${d}.com`) ?? null;
}

/**
 * A guess at the name of a person: `robin.okafor@…` is Robin Okafor. Empty where there is only one word,
 * which is as often a nickname, an initial with a surname, or a department.
 */
export function nameFrom(email: string): string {
  const local = email.slice(0, Math.max(0, email.lastIndexOf('@'))).replace(/\+.*$/, '');
  const words = local.split(/[._-]+/).map((w) => w.replace(/\d+$/, '')).filter(Boolean);
  if (words.length < 2 || words.length > 4 || words.some((w) => !/^\p{L}+$/u.test(w)) || words.every((w) => w.length < 2)) return '';
  return words.map((w) => w[0]!.toUpperCase() + w.slice(1).toLowerCase()).join(' ');
}
