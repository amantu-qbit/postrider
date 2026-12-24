// Pictures that were copied in this window. Any web page can write down the address of a picture in
// any message, and the app would attach it to what is being written. So only an address that was
// really copied here counts.
const addresses = new Set<string>();

export function rememberPictures(selection: Selection | Range | null | undefined): void {
  if (!selection || (selection instanceof Range ? selection.collapsed : selection.isCollapsed)) return;
  const range = selection instanceof Range ? selection : selection.getRangeAt(0);
  for (const img of range.cloneContents().querySelectorAll('img')) addresses.add(img.src);
}
export const pictureCopied = (address: string): boolean => addresses.has(address);
