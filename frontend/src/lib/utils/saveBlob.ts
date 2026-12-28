/**
 * Hand a Blob made in the page to the browser as a download.
 *
 * Always a download, never a navigation: the `download` attribute keeps
 * the browser from rendering the bytes in this origin, whatever type the
 * Blob says it is.
 */
export function saveBlob(blob: Blob, name: string): void {
	const url = URL.createObjectURL(blob);
	const link = document.createElement('a');
	link.href = url;
	link.download = name;
	link.rel = 'noopener';
	link.hidden = true;
	document.body.append(link);
	link.click();
	link.remove();
	// The download has its own reference once it has started.
	setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
