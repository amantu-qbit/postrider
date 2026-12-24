// Notices when a text speaks of an attachment. Forgetting the file is the most common mistake in
// mail; asking for no reason is the most annoying reminder. So the words have to be specific, and
// what only refers to a file of somebody else does not count.

/** What announces a file, in the languages people write in. Word edges are checked separately. */
const WORDS = [
  // English
  'attached', 'attachments?', 'attaching', "(?:i|i'll|i’ll|i will|we|we'll|we’ll) attach", '(?:is|are|please find|find) enclosed', 'enclosed (?:is|are|please|you will|you(?:\'|’)ll)',
  // German
  'anbei', 'angehängt', 'angehängte[mnrs]?', '(?:im|als|den|dem|einen|siehe|s\\.) anhang', 'anhänge', '(?:in der|als|siehe|s\\.|beiliegende[nr]?) anlagen?', 'beigefügt', 'beigefügte[mnrs]?', 'beiliegend', 'beiliegende[mnrs]?', 'häng(?:e|en)\\s[^.!?\\n]{0,60}\\s?an',
  // French
  'ci-joint(?:e|es|s)?', 'pi[eè]ces? jointes?', '(?:en|voir|cf\\.?) pj', 'en annexe', "j['’]ai joint", 'je joins', 'je vous joins', 'je t(?:e |[\'’])joins', 'fichiers? joints?', 'documents? joints?', 'photos? jointes?',
  // Spanish, Portuguese, Catalan
  'adjunt[oa]s?', 'adjuntamos', 'adjunté', 'he adjuntado', 'anexos?', 'anexad[oa]s?', 'anexei', 'em anexo', 'anexamos', 'adjunts?',
  // Italian, Romanian
  'allegat[oaie]', 'in allegato', 'allego', 'alleghiamo', 'ata[sș]at(?:e|ă|a|ul|ele)?', 'anexat(?:e|ă|a)?',
  // Dutch
  'bijlagen?', 'bijgevoegd', 'bijgevoegde', 'bijgesloten', 'bijgaand', 'bijgaande', 'als bijvoegsel',
  // Swedish, Danish, Norwegian, Finnish, Icelandic
  'bifogad[et]?', 'bifogar', 'bifogat', 'bilagor', '(?:i|se) bilaga(?:n)?', 'vedhæftet', 'vedhæftede', 'vedhæfter', 'vedlagt', 'vedlagte', 'vedlegg(?:et)?', 'vedlegger', 'vedlægger', 'liitteenä', 'liitteet', 'liitetiedosto', 'ohessa', 'oheisena', 'oheinen', 'viðhengi', 'meðfylgjandi',
  // Polish, Czech, Slovak, Hungarian, Croatian, Slovene
  'załącznik(?:i|u|iem|ach|ami)?', 'w załączeniu', 'załączam', 'załączamy', 'załączon[ayeo]', 'v příloze', 'příloh[auoy]?', 'přikládám', 'přiložen[áéýoy]?', 'v prílohe', 'príloh[auoy]?', 'prikladám', 'mellékletben', 'mellékelten', 'melléklet(?:et|ek|eket)?', 'mellékelt', 'csatolva', 'csatoltam', 'csatolom', 'csatolmány(?:t|ok)?', 'u prilogu', 'v prilogi', 'v priponki', 'prilažem', 'prilagam',
  // Russian, Ukrainian, Bulgarian, Greek
  'во вложении', 'вложени[еяию]', 'вложенн(?:ый|ом|ые|ых|ая|ое)', 'прикрепил[аи]?', 'прикрепл[её]н(?:ный|ные|ном|о|ы)?', 'прикладываю', 'прилагаю', 'прилагается', 'у вкладенні', 'вкладення', 'прикріпи(?:в|ла|ли)', 'прикріплен(?:ий|і|о)', 'додаю файл', 'прикачен(?:и|о|ия|ият)?', 'приложен(?:и|о|ия|ият)?', 'συνημμέν(?:ο|α|ου|ων|η)', 'επισυνάπτ(?:ω|ουμε|εται|ονται)', 'επισύναψα',
  // Turkish, Vietnamese, Indonesian, Malay
  'ekte', 'ekteki', 'ekli', 'ekledim', 'eklenmiştir', 'ek olarak gönderiyorum', 'đính kèm', 'terlampir', 'lampiran', 'dilampirkan', 'saya lampirkan',
];
/** Scripts without spaces between words, or with endings glued on, where edges mean little. */
const ANYWHERE = ['添付', '附件', '附檔', '附档', '随信附上', '隨信附上', '附上', '첨부', 'مرفق', 'المرفق', 'مرفقات', 'ارفقت', 'أرفقت', 'पیوست', 'پیوست', 'ضمیمه', 'מצורף', 'מצורפת', 'מצורפים', 'מצ"ב', 'מצ״ב', 'צירפתי', 'संलग्न', 'अटैच', 'แนบไฟล์', 'ไฟล์แนบ', 'แนบมา', 'সংযুক্ত'];

/** The other side's file, no file at all, or not a file. Taken out before looking. */
const NOT_OURS = [
  '(?:no|without(?: an| any| the)?|your|his|her|their|previous|earlier|last|original|missing|open(?:ed)? the|got the|received the|see no) attach(?:ment|ments|ed)',
  "(?:any|the|an) attachments? (?:in|to|of|from) your", 'attached to (?:you|him|her|them|us|me|it|one another|each other|(?:my|your|his|her|our|their) \\p{L}+|the (?:idea|place|house|city|wall|car|people|building))',
  '(?:emotionally|firmly|deeply|very|so|too|no strings) attached', 'attach(?:ed)? (?:great |much |little |any |no |more )?(?:importance|value|weight|significance)', 'no strings attached', 'attachment (?:theory|styles?|parenting)',
  '(?:dein|deine|deinen|deinem|deiner|ihr|ihre|ihren|ihrem|ihrer|euer|eure|eurem|eurer|kein|keine|keinen|ohne)\\s+(?:anhang|anhänge|anlagen?)', '(?:votre|ta|sans|aucune) pièces? jointes?', '(?:tu|su|sin|ningún) adjuntos?', '(?:tuo|suo|vostro|senza|nessun) allegat[oi]',
];

const edge = (list: string[]) => new RegExp(`(?<![\\p{L}\\p{N}_])(?:${list.join('|')})(?![\\p{L}\\p{N}_])`, 'giu');
let found: RegExp | undefined;
let ignored: RegExp | undefined;

/** Whether the text says that something is attached. Give it only what the user wrote: see `ownWords`. */
export function mentionsAttachment(text: string): boolean {
  ignored ??= edge(NOT_OURS);
  found ??= edge(WORDS);
  const t = text.normalize('NFC').replace(/[\s\u00a0]+/g, ' ').replace(ignored, ' ');
  found.lastIndex = 0;
  return found.test(t) || ANYWHERE.some((w) => t.includes(w));
}

const BLOCK = 'p, div, li, br, h1, h2, h3, h4, h5, h6, pre, tr, td, hr, blockquote';

/** The words of the user: no signature, no original message, and no text of links that names a file. */
export function ownWords(html: string): string {
  // A parsed document that is not shown loads nothing and runs nothing.
  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const e of doc.querySelectorAll('.pr-signature, .gmail_signature, .gmail_quote, .gmail_attr, .pr-quote, blockquote, style')) e.remove();
  for (const e of doc.querySelectorAll(BLOCK)) e.after('\n');
  return plainWords(doc.body.textContent);
}
/** The same for a message without formatting, where quoted lines start with `>` and the signature with `-- `. */
export const plainWords = (text: string): string => text.replace(/\n-- ?\n[\s\S]*$/, '').split('\n').filter((l) => !/^\s*>/.test(l)).join('\n');
