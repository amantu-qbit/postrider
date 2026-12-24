import { describe, expect, it } from 'vitest';
import { objection } from './passphrase';

describe('objection', () => {
  it('refuses what is quickly guessed', () => {
    for (const p of ['', 'secret', 'aaaaaaaaaaaaaa', '24.12.1987 1987', '1234567890']) expect(objection(p), p).not.toBeNull();
  });
  it('accepts words, in any script', () => {
    for (const p of ['lantern orbit walnut fog', 'сорок два фонаря', '霧の灯台と四つの言葉です']) expect(objection(p), p).toBeNull();
  });
});
