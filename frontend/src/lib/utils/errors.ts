/** Error-handling helpers shared across pages and components. */
import { ApiError } from '$lib/api/client';
import { t } from '$lib/i18n/index.svelte';
import { ui } from '$lib/stores/ui.svelte';

/**
 * Human sentences for the `error_type` values the backend emits
 * (`ErrorKind::wire_name`, PascalCase — see `src/domain/errors.rs`).
 *
 * Keyed on `error_type` and never on message text, per the project's error
 * contract. The server's own message is accurate but written for an operator:
 * "Drive quota exceeded: 419764746 + 207929028 > 536870912 bytes" tells a user
 * nothing they can act on. These say what happened and, where there is one,
 * what to do about it.
 *
 * Only the types a user can meet and reason about are listed. Anything else
 * falls through to the server's message, which is better than a generic
 * "something went wrong" for the cases nobody has written copy for yet.
 */
function messageForErrorType(errorType: string): string | null {
	switch (errorType) {
		case 'QuotaExceeded':
			return t(
				'errors.quota_exceeded',
				'Not enough space. Free some up, or ask an administrator to raise the quota.'
			);
		case 'AccessDenied':
			return t('errors.access_denied', "You don't have permission to do that.");
		case 'NotFound':
			return t('errors.not_found', 'That item no longer exists.');
		case 'AlreadyExists':
		case 'Conflict':
			return t('errors.conflict', 'An item with that name is already there.');
		case 'PreconditionFailed':
			return t(
				'errors.precondition_failed',
				'This file was modified by someone else. Refresh and try again.'
			);
		case 'FileLocked':
			return t(
				'errors.file_locked',
				'A document is still open in an Office editor. Close it there first, then try again.'
			);
		case 'OfficeEditingOff':
			return t('errors.office_editing_off', 'Your organization has Office editing turned off.');
		case 'NoOfficeEditor':
			return t('errors.no_office_editor', 'No Office editor here can open this type of file.');
		case 'NoCopyAllowed':
			return t(
				'errors.no_copy_allowed',
				"You can't save a copy of this file here, because you may not change it or add files to its folder."
			);
		case 'OpenInAnotherEditor':
			return t(
				'errors.open_in_another_editor',
				'This document is being edited in an editor your organization no longer uses. Try again when it is closed there.'
			);
		case 'OfficeEditorUnreachable':
			return t(
				'errors.office_editor_unreachable',
				'The Office editor does not answer at the moment. Try again in a minute.'
			);
		case 'TransientBackend':
			return t('errors.transient_backend', 'Storage is temporarily unavailable. Try again.');
		// Raised by `apiErrorFromSdkError` when the fetch never produced a
		// response — the server was down or unreachable, not a failed action.
		case 'NetworkError':
			return t('errors.network', "Couldn't reach the server. Check your connection and try again.");
		default:
			return null;
	}
}

/** Normalise an unknown thrown value into a human-readable message. */
export function errorMessage(e: unknown): string {
	if (e instanceof ApiError && e.errorType) {
		const friendly = messageForErrorType(e.errorType);
		if (friendly) return friendly;
	}
	return e instanceof Error ? e.message : String(e);
}

/**
 * Raise an error toast for a caught value — the canonical catch-block handler.
 * Replaces the repeated `ui.notify(e instanceof Error ? e.message : String(e), 'error')`.
 */
export function errorToast(e: unknown): void {
	ui.notify(errorMessage(e), 'error');
}
