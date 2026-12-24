import type { RuleAction } from '$lib/ipc/api.gen';
import { describe, expect, it } from 'vitest';
import { build } from './query';
import { actionsOf, addresses, conditions, deeds, describeDeed, filterFields, filterName, sentence, suitsOlderMail } from './rule';

const every: RuleAction[] = [
  { type: 'never_junk' }, { type: 'add_label', mailbox_id: 7 }, { type: 'add_label', mailbox_id: 9 }, { type: 'set_category', category: 'updates' }, { type: 'mark_read' }, { type: 'star' },
  { type: 'important' }, { type: 'quiet' }, { type: 'move', mailbox_id: 12 }, { type: 'forward', to: 'a@x.example' }, { type: 'forward', to: 'b@x.example' },
];

describe('filters', () => {
  it('keeps every action through the form', () => {
    expect(actionsOf(deeds(every))).toEqual(every);
    expect(actionsOf(deeds([]))).toEqual([]);
    // Twice the same would show twice, and send two copies.
    expect(deeds([...every, ...every]).labels).toEqual([7, 9]);
    expect(actionsOf(deeds([...every, ...every]))).toEqual(every);
    expect(actionsOf(deeds([{ type: 'archive' }]))).toEqual([{ type: 'archive' }]);
    expect(actionsOf(deeds([{ type: 'archive' }, { type: 'trash' }]))).toEqual([{ type: 'trash' }]);
  });

  it('is applied to older mail only if that can still have it', () => {
    expect(every.filter((a) => !suitsOlderMail([a])).map((a) => a.type)).toEqual(['never_junk', 'quiet', 'forward', 'forward']);
    expect(suitsOlderMail([{ type: 'quiet' }, { type: 'star' }])).toBe(true);
    expect(suitsOlderMail([])).toBe(false);
  });

  it('shows terms without a field among the words', () => {
    const f = filterFields('from:dana is:unread newer_than:7d in:"Harbour maps" contract');
    expect(f).toMatchObject({ from: 'dana', words: 'contract newer_than:7d in:"Harbour maps" is:unread', unread: false, within: '', where: '' });
    expect(build(f)).toBe('from:dana contract newer_than:7d in:"Harbour maps" is:unread');
  });

  it('says in words what a query asks for', () => {
    expect(sentence(conditions('from:codeberry.example has:attachment')!)).toBe('From codeberry.example, with an attachment');
    expect(sentence(conditions('from:(a@x.example OR b@x.example) subject:"proof print" -draft larger:5M')!)).toBe('From a@x.example or b@x.example, with “proof print” in the subject, without “draft”, larger than 5 MB');
    expect(conditions('{a b} from:c')).toBeNull();
    expect(conditions('label:money')).toBeNull();
    expect(filterName('label:money')).toBe('label:money');
    expect(filterName(`from:${'x'.repeat(80)}@example.org`)).toHaveLength(60);
  });

  it('says in words what happens', () => {
    const texts = [...every, { type: 'archive' as const }, { type: 'trash' as const }].map((a) => describeDeed(a, (id) => `#${id}`));
    expect(new Set(texts).size).toBe(texts.length);
    expect(texts[1]).toBe('add the label #7');
  });

  it('takes several addresses to forward to', () => {
    expect(addresses(' a@x.example, b@x.example;c@x.example ')).toEqual(['a@x.example', 'b@x.example', 'c@x.example']);
  });
});
