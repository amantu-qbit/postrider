import { describe, expect, it } from 'vitest';
import { hasFormatting, htmlToText, textToHtml } from './plaintext';

describe('htmlToText', () => {
  it('gives each line of the editor a line, and keeps blank ones', () => {
    expect(htmlToText('<div>Hi Ann,</div><div><br></div><div>one<br>two</div><div><br></div><div><br></div><div>Robin</div>')).toBe('Hi Ann,\n\none\ntwo\n\n\nRobin');
  });
  it('keeps paragraphs apart, as mail programs do', () => {
    expect(htmlToText('<p>a</p><p>b</p><div>c</div>')).toBe('a\n\nb\n\nc');
    expect(htmlToText('<p><br></p><div>x</div>')).toBe('\nx');
  });
  it('writes lists, quotes, links and rules with characters', () => {
    expect(htmlToText('<ul><li>a</li><li><b>b</b></li><ul><li>c</li></ul></ul><ol start="3"><li>x</li><li>y</li></ol>')).toBe('- a\n- b\n  - c\n3. x\n4. y');
    expect(htmlToText('<div>He said:</div><blockquote><div>one</div><blockquote>two</blockquote></blockquote><div>ok</div>')).toBe('He said:\n\n> one\n>\n>> two\n\nok');
    expect(htmlToText('see <a href="https://x.example/a">the plan</a>, <a href="https://x.example/">x.example</a> or <a href="mailto:a@x.example">a@x.example</a>')).toBe('see the plan <https://x.example/a>, x.example or a@x.example');
    expect(htmlToText('a<hr>b')).toBe(`a\n${'-'.repeat(30)}\nb`);
  });
  it('treats white space as a browser does, and keeps it where it counts', () => {
    expect(htmlToText('<div>\n  a   b\n <b> c</b>\n</div>')).toBe('a b c');
    expect(htmlToText('<div>&nbsp; x&nbsp;&nbsp;y</div>')).toBe('  x  y');
    expect(htmlToText('<pre>a\n  b\n\nc</pre>')).toBe('a\n  b\n\nc');
  });
  it('names pictures and separates the cells of a table', () => {
    expect(htmlToText('<img alt="Chart" src="x"><table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>')).toBe('[Chart]\na\tb\nc\td');
  });
});

describe('textToHtml', () => {
  it('escapes what is not markup', () => {
    expect(textToHtml('a <b> & "c"')).toBe('<div dir="auto">a &lt;b&gt; &amp; &quot;c&quot;</div>');
  });
  it('comes back as the same text', () => {
    for (const t of ['', 'a', 'a\nb', '\n\na\n\n', '  indented\n    more', 'a  b   c', 'trailing \nx', '<div>&nbsp;</div>', '> quoted\n>> twice', '- list\n1. x', 'א\nb', 'a\tb'.replaceAll('\t', '    ')]) expect(htmlToText(textToHtml(t)), JSON.stringify(t)).toBe(t);
  });
});

describe('hasFormatting', () => {
  it('knows what would be lost', () => {
    for (const h of ['<b>x</b>', '<div style="text-align:center">x</div>', '<ul><li>x</li></ul>', '<img src="cid:x">', '<a href="https://x.example/a">here</a>', '<blockquote>x</blockquote>', '<span style="color:red">x</span>']) expect(hasFormatting(h), h).toBe(true);
    for (const h of ['', '<div dir="auto">x</div>', '<div>a<br>b</div>', '<b></b>', '<a href="https://x.example/a">https://x.example/a</a>', '<div class="pr-signature">Robin</div>']) expect(hasFormatting(h), h).toBe(false);
  });
});
