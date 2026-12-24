import type { IconName } from '$lib/components/icons.gen';

/** An icon by type. The name decides where the type says nothing. */
export function fileIcon(mime: string, name: string): IconName {
  const ext = name.toLowerCase().split('.').pop() ?? '';
  if (mime.startsWith('image/')) return 'fileimage';
  if (mime.startsWith('video/')) return 'filevideo';
  if (mime.startsWith('audio/')) return 'fileaudio';
  if (mime === 'text/calendar' || ext === 'ics') return 'calendar';
  if (/spreadsheet|excel|csv/.test(mime) || /^(xlsx?|ods|csv|numbers)$/.test(ext)) return 'filetable';
  if (/zip|compressed|tar|7z|rar/.test(mime) || /^(zip|gz|tgz|7z|rar|xz|zst)$/.test(ext)) return 'filezip';
  if (/pdf|word|document|text/.test(mime) || /^(pdf|docx?|odt|txt|md|rtf|pages)$/.test(ext)) return 'filetext';
  return 'file';
}
