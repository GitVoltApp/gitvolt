import type { ImageSource } from './sources';

/** The image as PNG bytes: drawn to a canvas at its natural size (an SVG at its intrinsic size),
 * since clipboards generally want image/png whatever the file's own format. */
export async function imagePng(src: ImageSource): Promise<Blob> {
  const img = new Image();
  img.src = src.url;
  await img.decode();
  const w = src.intrinsic?.w ?? img.naturalWidth;
  const h = src.intrinsic?.h ?? img.naturalHeight;
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(w));
  canvas.height = Math.max(1, Math.round(h));
  canvas.getContext('2d')!.drawImage(img, 0, 0, canvas.width, canvas.height);
  return new Promise((resolve, reject) => canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('Could not encode the image'))), 'image/png'));
}

/** Puts the image on the system clipboard as PNG. */
export async function copyImage(src: ImageSource): Promise<void> {
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': imagePng(src) })]);
}
