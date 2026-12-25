/**
 * Where a share notification's resource opens in the web app. Moved out of
 * `NotificationRow.svelte` so each branch can be unit-tested without
 * rendering the bell.
 */
import { secureViewPath } from '$lib/utils/secureView';

/** Best-effort resource link by kind:
 *
 *  - `folder` → `/files/{id}` (SvelteKit's `/files/[...path]`
 *    route resolves by UUID; the caller has Read on the shared
 *    folder by construction of the grant).
 *  - `file`   → `/shared-with-me?file={id}` — the `/files/{id}`
 *    route requires a FOLDER id AND access to the parent folder,
 *    neither of which is guaranteed for a file-scoped grant.
 *    `/shared-with-me` is the guaranteed-accessible home for
 *    shares (every recipient of a `share_granted` sees their
 *    row here), and its `?file=` deep link opens the inline
 *    FileViewer.
 *  - `drive`  → `/files/{navigate_folder_id}` — the drive
 *    itself has no browsable URL, but its root folder does.
 *    Backend enrichment populates `navigate_folder_id` from
 *    `Drive.root_folder_id`. If the lookup failed at ingest
 *    (`navigate_folder_id` absent), the row falls back to
 *    bold-text — better silent than a broken link.
 *  - `role: secure_viewer` on a file or folder → the secure viewer
 *    (`/secure-view/{file|folder}/{id}`), which draws watermarked
 *    pages instead of reading the bytes.
 *  - Other kinds (calendar, address_book, playlist) → `null`.
 *    Not reachable via `/files/*`; the row renders the
 *    resource name as bold text (not a link). Adding routing
 *    for those = one branch here + backend enrichment for the
 *    kind.
 *
 *  `resource_path` on the payload is kept as a display-time
 *  snapshot (used by hover / a11y labels) but not the anchor
 *  target; the anchor uses `resource_id` (or
 *  `navigate_folder_id`) so the link survives future renames +
 *  moves. See `docs/plan/templated-messages.md § File
 *  notification routing`. */
export function resourceHref(payload: unknown): string | null {
	if (typeof payload !== 'object' || payload === null) return null;
	const p = payload as Record<string, unknown>;
	const type = p.resource_type;
	const id = p.resource_id;
	if (typeof id !== 'string' || id.length === 0) return null;
	// A view-only share opens in the secure viewer: the ordinary file
	// and folder views read the bytes, which a secure viewer may not.
	if (p.role === 'secure_viewer' && (type === 'file' || type === 'folder')) {
		return secureViewPath(type, id);
	}
	if (type === 'folder') return `/files/${id}`;
	if (type === 'file') return `/shared-with-me?file=${encodeURIComponent(id)}`;
	if (type === 'drive') {
		const navId = p.navigate_folder_id;
		if (typeof navId === 'string' && navId.length > 0) {
			return `/files/${navId}`;
		}
		// Enrichment failed at ingest — no browsable target.
		// Bold-text fallback in the template.
		return null;
	}
	return null;
}

/** The notification kinds about a file's discussion (comments, suggested edits). */
const DISCUSSION_KINDS: ReadonlySet<string> = new Set([
	'comment_mentioned',
	'comment_replied',
	'suggestion_created',
	'suggestion_decided'
]);

export function isDiscussionKind(kind: string): boolean {
	return DISCUSSION_KINDS.has(kind);
}

/**
 * Where a comment or suggestion notification opens: the file with its
 * discussion beside it, scrolled to the thread or opened on the suggested
 * edit. `/discussion/{id}` needs only the file, not a folder the reader
 * can browse — a mention on a file shared by itself gives no such folder.
 */
export function discussionHref(payload: unknown): string | null {
	if (typeof payload !== 'object' || payload === null) return null;
	const p = payload as Record<string, unknown>;
	const fileId = p.file_id;
	if (typeof fileId !== 'string' || fileId.length === 0) return null;
	const base = `/discussion/${encodeURIComponent(fileId)}`;
	if (typeof p.suggestion_id === 'string' && p.suggestion_id) {
		return `${base}?suggestion=${encodeURIComponent(p.suggestion_id)}`;
	}
	if (typeof p.thread_id === 'string' && p.thread_id) {
		return `${base}?thread=${encodeURIComponent(p.thread_id)}`;
	}
	return base;
}

/** The link for any persistent notification, by its kind. */
export function notificationHref(kind: string, payload: unknown): string | null {
	return isDiscussionKind(kind) ? discussionHref(payload) : resourceHref(payload);
}
