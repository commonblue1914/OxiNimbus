import { afterEach, describe, it, expect, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import { ui } from '$lib/stores/ui.svelte';
import { errorMessage } from '$lib/utils/errors';
import { partnerErrorMessage, shareChangeRefused } from './partnerErrors';

/** A refusal as the server sends it: a status, a type and its own sentence. */
function refusal(status: number, type: string, message: string) {
	return new ApiError(status, 'Refused', '/api/partners/invites', type, message);
}

describe('partnerErrorMessage', () => {
	// Pin: the server's sentence is shown as written. The general helper
	// swaps a typed answer for a sentence about files, and on these screens
	// every one of them says something that did not happen: a share that is
	// not accepted yet read "This file was modified by someone else", too
	// many open invitations read "Not enough space", a partner whose
	// administrator has not approved this organization yet read "You don't
	// have permission to do that".
	it.each([
		[412, 'PreconditionFailed', 'Accept the share first.'],
		[503, 'TransientBackend', 'Aurora GmbH could not be reached. Try again in a moment.'],
		[
			403,
			'AccessDenied',
			'Aurora GmbH did not accept the request. Its administrator may still need to add this organization to their list of partners.'
		],
		[
			507,
			'QuotaExceeded',
			'You have 5 invitations waiting. Remove one, or wait for one to be answered.'
		],
		[409, 'AlreadyExists', 'aurora.example is already on the list of partner organizations.'],
		[409, 'Conflict', 'This is already being shared with that person. Try again in a moment.']
	])("keeps the server's own sentence for a typed refusal (%i %s)", (status, type, sentence) => {
		const e = refusal(status, type, sentence);
		expect(partnerErrorMessage(e)).toBe(sentence);
		// The reason this function exists: the general helper says otherwise.
		expect(errorMessage(e)).not.toBe(sentence);
	});

	// Pin: "not found" is the one typed answer whose server text is not for
	// a person ("PartnerShare not found: 6f1c…"). It keeps the app's general
	// sentence instead of putting a record's kind and id on the page.
	it('words "not found" as the rest of the app does', () => {
		const gone = refusal(404, 'NotFound', 'PartnerShare not found: 6f1c0d2e');
		expect(partnerErrorMessage(gone)).toBe(errorMessage(gone));
		expect(partnerErrorMessage(gone)).not.toContain('6f1c0d2e');
	});

	// An answer that carries no sentence of the server's (a proxy's error
	// page, a dropped connection) is worded as everywhere else in the app.
	it('words anything else as the rest of the app does', () => {
		const bare = new ApiError(502, 'Bad Gateway', '/api/partner-shares/s1/items');
		expect(partnerErrorMessage(bare)).toBe(errorMessage(bare));
		expect(partnerErrorMessage(new Error('Not allowed'))).toBe('Not allowed');
		expect(partnerErrorMessage('gone')).toBe('gone');
	});
});

describe('shareChangeRefused', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	/** What the toast said, without raising one. */
	function toasts() {
		return vi.spyOn(ui, 'notify').mockReturnValue(0);
	}

	const switchedOff = refusal(
		403,
		'AccessDenied',
		'Sharing with Aurora GmbH is switched off at the moment.'
	);

	// Pin: the share dialog's list and "Shared by me" both change a share's
	// role and end date in place, and each had this choice written out for
	// itself. It is one function now, so its two halves are pinned here once
	// (and through each screen in `ShareDialog.test.ts` and
	// `routes/shared/page.test.ts`). For a partner contact the toast is the
	// server's sentence, which names what is wrong; the general wording would
	// say "You don't have permission to do that." about a partner that is
	// merely switched off.
	it("toasts the server's own sentence for a share with a partner contact", () => {
		const notify = toasts();
		shareChangeRefused(switchedOff, true);
		expect(notify).toHaveBeenCalledTimes(1);
		expect(notify).toHaveBeenCalledWith(
			'Sharing with Aurora GmbH is switched off at the moment.',
			'error'
		);
	});

	// The other half: anyone else's refusal keeps the general toast. The
	// server's text for a colleague's share is not written for the reader
	// ("caller lacks Manage on folder r1").
	it('toasts the general wording for anyone else', () => {
		const notify = toasts();
		const denied = refusal(403, 'AccessDenied', 'caller lacks Manage on folder r1');
		shareChangeRefused(denied, false);
		expect(notify).toHaveBeenCalledTimes(1);
		expect(notify).toHaveBeenCalledWith(errorMessage(denied), 'error');
		expect(errorMessage(denied)).not.toContain('caller lacks');
	});
});
