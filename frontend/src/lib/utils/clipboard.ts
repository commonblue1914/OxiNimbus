/**
 * Copy a text to the clipboard and say how it went.
 *
 * Why it exists: the same try / copy / toast lines stood on the admin page
 * (the generated key, the diagnostics), on the administrator's partner card
 * (the organization's address) and on a new invitation's panel (the code,
 * the link), each with its own copy of the two sentences.
 *
 * The outcome is a toast both ways, also from inside a card or a panel: a
 * copy is not a result anyone waits in front of, and the clipboard failing
 * is the browser's business, not the surface's. What was to be copied stays
 * on screen, so the person can still select it by hand.
 *
 * Answers whether the text was copied, for a caller that wants to do more
 * than the toast. (`copyShareLink` in `api/endpoints/shares` is the other
 * copy helper: it makes a share address absolute first and leaves the
 * wording to its caller.)
 */
import { t } from '$lib/i18n/index.svelte';
import { ui } from '$lib/stores/ui.svelte';

export async function copyText(text: string): Promise<boolean> {
	try {
		await navigator.clipboard.writeText(text);
		ui.notify(t('common.copied', 'Copied to clipboard'), 'success');
		return true;
	} catch {
		ui.notify(t('common.copy_failed', 'Copy failed'), 'error');
		return false;
	}
}
