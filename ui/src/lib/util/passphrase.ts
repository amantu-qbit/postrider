/** Why a passphrase will not do, or `null` if it will. Length matters more than odd characters. */
export function objection(p: string): string | null {
  if (Array.from(p).length < 10) return 'Use at least 10 characters. Four random words are easy to remember and hard to guess.';
  if (new Set(p).size < 5) return 'This repeats the same few characters.';
  if (/^[\d\s.\-/]+$/.test(p) && p.length < 20) return 'Dates and numbers are quick to guess. Add some words.';
  return null;
}
