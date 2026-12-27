/**
 * Secure view helpers shared by the viewer pages, "Shared with me" and the
 * notification bell: which shares are view-only, and how a refusal from
 * `/api/secure-view/*` reads to a person.
 */
import { ApiError } from '$lib/api/client';
import { errorMessage } from '$lib/utils/errors';
import { t } from '$lib/i18n/index.svelte';

/**
 * Whether a share lets its holder look but not fetch the bytes: `view`
 * without `read`. Such an item opens in the secure viewer, and nothing
 * offers to download it — every byte door would refuse anyway.
 */
export function isViewOnly(permissions: readonly string[] | undefined): boolean {
	return !!permissions && permissions.includes('view') && !permissions.includes('read');
}

/** In-app address of the secure viewer for a file or a folder. */
export function secureViewPath(kind: 'file' | 'folder', id: string): string {
	return `/secure-view/${kind}/${encodeURIComponent(id)}`;
}

/**
 * What to tell the person when a secure-view request fails. The server
 * answers 403 only when the organization has the feature off, 404 for
 * anything the caller may not see — whether it exists or not — and 503
 * while the page renderer or the Office editor behind it is busy.
 */
export function secureViewProblem(e: unknown): { title: string; hint: string; retry?: boolean } {
	if (e instanceof ApiError && e.status === 403) {
		return {
			title: t('secure_view.off_title', 'Secure view is turned off'),
			hint: t(
				'secure_view.off_hint',
				'Your organization has turned off view-only sharing. Ask an administrator, or the person who shared this with you.'
			)
		};
	}
	if (e instanceof ApiError && e.status === 404) {
		return {
			title: t('secure_view.not_found_title', 'Not available'),
			hint: t(
				'secure_view.not_found_hint',
				"This item doesn't exist, or it isn't shared with you any more."
			)
		};
	}
	if (e instanceof ApiError && e.status === 503) {
		return {
			title: t('secure_view.busy_title', 'The server is busy'),
			hint: t(
				'secure_view.busy_hint',
				"It couldn't draw this file just now. Try again in a moment."
			),
			retry: true
		};
	}
	return { title: t('secure_view.load_failed', "Couldn't load this item"), hint: errorMessage(e) };
}
