import { describe, expect, it } from 'vitest';
import { mentionsAttachment, ownWords, plainWords } from './mentions';

describe('mentionsAttachment', () => {
  it('notices an announced file in many languages', () => {
    const yes = [
      'Please find attached the second proof.', "I've attached the plan.", 'See the attachment for details', 'I’ll attach the invoice', 'Attached is the map', 'Enclosed please find our offer', 'Files attached!',
      'Anbei die Rechnung.', 'Im Anhang findest du das Protokoll.', 'Die Datei ist angehängt', 'siehe Anhang', 'in der Anlage erhalten Sie das Angebot', 'Beigefügt finden Sie', 'Ich hänge dir den Plan an.',
      'Vous trouverez ci-joint le contrat', 'Voir la pièce jointe', 'Je vous joins le plan', 'en pièces jointes',
      'Te envío adjunto el informe', 'Los documentos adjuntos', 'Segue em anexo a fatura', 'Anexei o contrato', "Us envio l'informe adjunt",
      'In allegato trova la fattura', 'Allego il preventivo', 'Am atașat factura', 'Zie de bijlage', 'Bijgevoegd vind je het plan', 'Bijgaand de offerte',
      'Bifogar fakturan', 'Se bilaga', 'Vedhæftet er planen', 'Vedlagt følger', 'Se vedlegg', 'Liitteenä lasku', 'W załączniku przesyłam fakturę', 'Załączam umowę', 'V příloze posílám', 'Přikládám smlouvu', 'Mellékelten küldöm', 'Csatolva küldöm', 'U prilogu šaljem',
      'Во вложении договор', 'Прикрепил файл', 'Прилагаю счёт', 'У вкладенні рахунок', 'Приложено изпращам', 'Σας στέλνω συνημμένο το αρχείο', 'Επισυνάπτω το τιμολόγιο',
      'Ekte faturayı bulabilirsiniz', 'Tôi gửi đính kèm hợp đồng', 'Terlampir surat', '資料を添付します', '请查看附件', '附上合約', '파일을 첨부합니다', 'تجد الملف المرفق', 'מצורף החוזה', 'מצ"ב החוזה', 'फ़ाइल संलग्न है', 'ไฟล์แนบ',
    ];
    for (const t of yes) expect(mentionsAttachment(t), t).toBe(true);
  });
  it('finds words that stand at the end of a line or next to a sign', () => {
    for (const t of ['(attached)', 'proof attached.', 'the\u00a0attachment:', 'As attached\nRobin', 'AS ATTACHED', 'ci\u2011joint ci-joint']) expect(mentionsAttachment(t), t).toBe(true);
  });
  it('does not ask without a reason', () => {
    const no = [
      '', 'Shall we meet on Tuesday?', 'Thank you for your attachment.', 'I could open your attachment without trouble', 'There was no attachment', 'I am emotionally attached to that car', 'We are very attached to the house', 'I attach great importance to this',
      'No strings attached', 'It is attached to the wall', 'Danke für deinen Anhang', 'Ihre Anlage ist angekommen', 'Die Anlage läuft wieder', 'Sie ist sehr anhänglich', 'Ohne Anhang', 'Merci pour votre pièce jointe', 'Join us', 'le joint est cassé', 'We detached the trailer', 'Gracias por tu adjunto', 'tekst', 'annexe du bâtiment', 'The annex is closed',
    ];
    for (const t of no) expect(mentionsAttachment(t), t).toBe(false);
  });
  it('stays fast on a long text', () => {
    const text = 'I hänge the coat on the wall and attach nothing. '.repeat(6000);
    const start = process.cpuUsage();
    mentionsAttachment(text);
    expect(process.cpuUsage(start).user / 1000).toBeLessThan(400);
  });
});

describe('the words of the user', () => {
  it('leaves out the original message and the signature', () => {
    const html = '<div>Fine with me.</div><div class="pr-signature"><div>Robin, attachments welcome</div></div><div class="gmail_quote"><div class="gmail_attr">On Monday Ann wrote:</div><blockquote>see attached</blockquote></div>';
    expect(ownWords(html).trim()).toBe('Fine with me.');
    expect(mentionsAttachment(ownWords(html))).toBe(false);
    expect(mentionsAttachment(ownWords('<div>See</div><div>attached<b> file</b></div>'))).toBe(true);
  });
  it('keeps words of different lines apart', () => {
    expect(ownWords('<div>un</div><div>attached</div>').split('\n').filter(Boolean)).toEqual(['un', 'attached']);
    expect(ownWords('a<br>b')).toBe('a\nb');
  });
  it('does the same for plain text', () => {
    expect(plainWords('Fine.\n> see attached\n>> older\nBye\n-- \nRobin (attachments welcome)')).toBe('Fine.\nBye');
  });
});
