import { expect, it } from 'vitest';
import { readMailto } from './mailto';

it('reads address, subject and text', () => {
  expect(readMailto('mailto:leave%2Bme@list.example?subject=un%20subscribe&body=a%0D%0Ab')).toEqual({ to: 'leave+me@list.example', subject: 'un subscribe', body: 'a\r\nb' });
});
it('keeps a plus sign, takes further recipients, survives broken escapes', () => {
  expect(readMailto('MAILTO:a+b@x.example?To=c@x.example&Subject=1+1')).toEqual({ to: 'a+b@x.example, c@x.example', subject: '1+1', body: '' });
  expect(readMailto('mailto:%zz@x.example').to).toBe('%zz@x.example');
});
