import { describe, expect, it } from 'vitest';
import { fromOffice } from './office';

const word = (body: string, rules = '') => `<html xmlns:o="urn:schemas-microsoft-com:office:office"><head><style><!--${rules}--></style></head><body lang=EN-GB><!--StartFragment-->${body}<!--EndFragment--></body></html>`;
const item = (level: number, mark: string, words: string) =>
  `<p class=MsoListParagraph style='text-indent:-18.0pt;mso-list:l0 level${level} lfo1'><!--[if !supportLists]--><span style='font-family:Symbol'><span style='mso-list:Ignore'>${mark}<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><!--[endif]-->${words}</p>`;
const plain = (html: string) => fromOffice(html).replace(/<!--.*?-->| style="[^"]*"| class="[^"]*"/g, '');

describe('fromOffice', () => {
  it('leaves everything else as it is', () => {
    for (const html of ['<p>Hello <b>there</b>', '<ul><li>a</ul>', '<table><td>1', '', 'a < b']) expect(fromOffice(html)).toBe(html);
  });

  it('makes one list of the lines of a list', () => {
    expect(plain(word(`${item(1, '·', 'One')}\n${item(1, '·', 'Two')}<p>Then</p>${item(1, '·', 'Another')}`)))
      .toBe('<ul><li>One</li><li>Two</li></ul>\n<p>Then</p><ul><li>Another</li></ul>');
  });
  it('knows numbers and letters, and where they begin', () => {
    expect(plain(word(`${item(1, '1.', 'One')}${item(1, '2.', 'Two')}`))).toBe('<ol><li>One</li><li>Two</li></ol>');
    expect(plain(word(`${item(1, '7)', 'Seven')}`))).toBe('<ol start="7"><li>Seven</li></ol>');
    expect(plain(word(`${item(1, '(a)', 'First')}${item(1, '(b)', 'Second')}`))).toBe('<ol type="a"><li>First</li><li>Second</li></ol>');
    // The second kind of dot in Word is the letter o.
    expect(plain(word(item(1, 'o', 'Dot')))).toBe('<ul><li>Dot</li></ul>');
  });
  it('puts a list into the line above, and comes back out of it', () => {
    expect(plain(word(`${item(1, '1.', 'One')}${item(2, 'a.', 'Under one')}${item(3, '·', 'Deep')}${item(1, '2.', 'Two')}`)))
      .toBe('<ol><li>One<ol type="a"><li>Under one<ul><li>Deep</li></ul></li></ol></li><li>Two</li></ol>');
    // Copied from the middle of a list.
    expect(plain(word(`${item(2, '·', 'Under')}${item(1, '·', 'Out')}`))).toBe('<ul><li><ul><li>Under</li></ul></li><li>Out</li></ul>');
    // Dots after numbers are another list.
    expect(plain(word(`${item(1, '1.', 'One')}${item(1, '·', 'Dot')}`))).toBe('<ol><li>One</li></ol><ul><li>Dot</li></ul>');
  });
  it('leaves a line alone that only says it belongs to a list', () => {
    const line = '<p style="mso-list:none">Text</p>';
    expect(fromOffice(word(line))).toContain(line);
  });

  it('leaves out what was not to be seen', () => {
    expect(plain(word('<p>Seen<span style="mso-hide:all">hidden</span></p><table><tbody><tr style="display:none"><td>gone</td></tr><tr><td>there</td></tr></tbody></table>')))
      .toBe('<p>Seen</p><table><tbody><tr><td>there</td></tr></tbody></table>');
  });

  it('writes the look of cells onto the cells', () => {
    const doc = new DOMParser().parseFromString(fromOffice(word('<table><tr><td class="a">1</td><td class="a b" style="padding-left:9px">2</td><td>3</td></tr></table>',
      'td {padding-left:1px;font-size:11pt} .a {text-align:right;font-weight:700;padding-left:5px} td.b {text-align:center}')), 'text/html');
    const [one, two, three] = [...doc.querySelectorAll('td')].map((c) => c.style);
    expect([one!.textAlign, one!.fontWeight, one!.paddingLeft, one!.fontSize]).toEqual(['right', '700', '5px', '']);
    // What is written on the cell counts most, then what is meant for less.
    expect([two!.textAlign, two!.fontWeight, two!.paddingLeft]).toEqual(['center', '700', '9px']);
    expect([three!.textAlign, three!.fontWeight, three!.paddingLeft]).toEqual(['', '', '1px']);
  });
  it('has the words of a cell in the cell itself', () => {
    const cell = (html: string) => `<table><tbody><tr><td>${html}</td></tr></tbody></table>`;
    expect(plain(word(cell('\n<p class="MsoNormal"><b>One</b><o:p></o:p></p>\n')))).toBe(cell('\n<b>One</b><o:p></o:p>\n'));
    expect(fromOffice(word(cell('<p align="right">1</p>')))).toContain('<td style="text-align: right;">1</td>');
    // Two paragraphs are two.
    for (const both of ['<p>a</p><p>b</p>', 'a<p>b</p>', '<p>a</p><img>']) expect(fromOffice(word(cell(both)))).toContain(cell(both));
  });
  it('takes nothing from rules it does not understand', () => {
    const cell = '<table><tbody><tr><td class="a">1</td></tr></tbody></table>';
    expect(fromOffice(word(cell, 'table td {padding:9px} .a:hover {color:red} @media print {.a {color:red}} .a > b {color:red} .a {position:fixed; background-image:url(https://evil.example/x)}'))).toContain(cell);
  });
  it('keeps the space between the paragraphs of Word', () => {
    const html = fromOffice(word('<p class="MsoNormal">a</p>', 'p.MsoNormal {margin:0cm;margin-bottom:8pt;font-size:11pt;color:black}'));
    expect(html).toMatch(/margin-bottom: 8pt/);
    expect(html).not.toMatch(/font-size|color/);
  });
});
