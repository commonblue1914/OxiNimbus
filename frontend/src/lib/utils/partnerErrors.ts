/**
 * The sentence for a failed call of the partner-sharing feature, on every
 * screen of it: the administrator's card, the contacts page, the share
 * dialog (for a contact), the received shares and their browser.
 *
 * The server writes these refusals for the person and names the partner in
 * them ("Aurora GmbH could not be reached. Try again in a moment."), so
 * they are shown as written. `errorMessage` by itself swaps a typed answer
 * for a general sentence about files, which is wrong here every time:
 *
 * - `AccessDenied` ("Aurora GmbH did not accept the request. Its
 *   administrator may still need to add this organization…") would read
 *   "You don't have permission to do that.";
 * - `QuotaExceeded` (too many partners, too many open invitations) would
 *   read "Not enough space…";
 * - `PreconditionFailed` (no address for partners yet, a share not
 *   accepted yet) would read "This file was modified by someone else…";
 * - `TransientBackend` (the partner did not answer) would read "Storage is
 *   temporarily unavailable…".
 *
 * One answer keeps the general wording: `NotFound`. The server's text for
 * it is "<kind> not found: <id>", which is for a log, not for a person.
 *
 * One function for all of them, so two screens cannot word the same
 * refusal differently.
 */
import { ApiError } from '$lib/api/client';
import { ui } from '$lib/stores/ui.svelte';
import { errorMessage, errorToast } from '$lib/utils/errors';

export function partnerErrorMessage(e: unknown): string {
	if (e instanceof ApiError && e.status >= 400 && e.errorType && e.errorType !== 'NotFound') {
		return e.message;
	}
	return errorMessage(e);
}

/**
 * Say, as a toast, that a change to a share that already exists (its role,
 * its end date) was refused.
 *
 * Two screens list shares row by row and change them in place: the share
 * dialog's list of people with access and "Shared by me". Each had this
 * choice written out for itself; one function, so the two cannot come to
 * word the same refusal differently.
 *
 * `withPartner` says whether the share is with a person at a partner
 * organization (the grant's `is_partner`). For one, the server writes the refusal for the reader and
 * names what is wrong ("Sharing with Aurora GmbH is switched off at the
 * moment."), so it is shown as written; the general toast would turn it
 * into "You don't have permission to do that.". Anyone else's refusal
 * keeps the general toast it always had.
 */
export function shareChangeRefused(e: unknown, withPartner: boolean): void {
	if (withPartner) ui.notify(partnerErrorMessage(e), 'error');
	else errorToast(e);
}
