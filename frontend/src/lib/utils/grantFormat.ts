/**
 * Grant / share display helpers.
 *
 * Lives in `utils/` rather than next to the grants HTTP wrappers in
 * `$lib/api/endpoints/grants.ts`: no network, pure role-string
 * mapping. Phase 4 of the OpenAPI migration retires the endpoints
 * wrapper; having this helper outside that tree means the retirement
 * doesn't take the role-collapse logic with it.
 */
import type { ShareRole } from '$lib/api/endpoints/grants';
import { t } from '$lib/i18n/index.svelte';

/**
 * Map a backend role string to the role the UI exposes. The server may emit the
 * full enum (`owner`/`editor`/`viewer`/`commenter`/`contributor`/`secure_viewer`);
 * the picker shows all but `contributor`, so collapse that one to its closest
 * neighbour rather than render an unknown option.
 * Anything the picker does not know collapses DOWN to Viewer, never up: a
 * role shown as an Editor would invite the owner to believe it can write.
 */
export function displayRole(role: string | undefined): ShareRole {
	if (
		role === 'owner' ||
		role === 'editor' ||
		role === 'commenter' ||
		role === 'viewer' ||
		role === 'secure_viewer'
	)
		return role;
	if (role === 'contributor') return 'editor';
	return 'viewer';
}

/** One role as the share UI presents it. */
export interface ShareRoleOption {
	v: ShareRole;
	/** Short label for a picker or a member row. */
	l: string;
	icon: string;
	/** What the role allows, for a tooltip. */
	hint: string;
}

/**
 * Every role the share UI can show, most privileged first (the order a
 * member list reads in; a picker reverses it so the safest comes first).
 *
 * The one list behind the share dialog and the "Shared by me" page. Each
 * used to keep its own copy, and a role added to one would have been
 * missing from the other — a secure viewer would then have rendered there
 * under the fallback as an ordinary viewer, which can download.
 */
export function shareRoles(): ShareRoleOption[] {
	return [
		{
			v: 'owner',
			l: t('share.role.canManage', 'Can manage'),
			icon: 'crown',
			hint: t('share.role.canManageHint', 'Can edit, share and manage access')
		},
		{
			v: 'editor',
			l: t('share.role.canEdit', 'Can edit'),
			icon: 'pencil-alt',
			hint: t('share.role.canEditHint', 'Can open, download and change')
		},
		{
			v: 'commenter',
			l: t('share.role.canComment', 'Can comment'),
			icon: 'comment',
			hint: t(
				'share.role.canCommentHint',
				'Can open, download, comment and suggest edits, but not change the file'
			)
		},
		{
			v: 'viewer',
			l: t('share.role.canView', 'Can view'),
			icon: 'eye',
			hint: t('share.role.canViewHint', 'Can open and download')
		},
		{
			v: 'secure_viewer',
			l: t('share.role.secureView', 'Secure view'),
			icon: 'shield-alt',
			hint: t(
				'share.role.secureViewHint',
				'Sees watermarked pages only: no download, no sync, no editing'
			)
		}
	];
}

/** Resource kinds the server accepts a secure-viewer grant on. */
export function secureViewApplies(kind: string): boolean {
	return kind === 'file' || kind === 'folder';
}

/** Resource kinds whose files can carry comments: a file, or a folder's files. */
export function commentsApply(kind: string): boolean {
	return kind === 'file' || kind === 'folder';
}

/**
 * The roles to offer for one resource.
 *
 * The secure option appears where the server would accept it — a file or
 * folder while the organization has secure view on — and, whatever the
 * switch, for a member who already holds it. Without that last case the
 * picker for such a member would show a role they do not have, and saving
 * any change from it would silently widen them to a viewer who can
 * download.
 *
 * "Can comment" follows the same rule with the comments switch: offered on
 * files and folders while comments are on, and always to a member who
 * already holds it (with comments off it reads as "Can view", which is
 * what the server then allows).
 */
export function offeredRoles(
	roles: ShareRoleOption[],
	opts: { kind: string; secureEnabled: boolean; commentsEnabled?: boolean; current?: ShareRole }
): ShareRoleOption[] {
	return roles.filter((r) => {
		if (r.v === 'secure_viewer')
			return (
				opts.current === 'secure_viewer' || (opts.secureEnabled && secureViewApplies(opts.kind))
			);
		if (r.v === 'commenter')
			return (
				opts.current === 'commenter' || (opts.commentsEnabled === true && commentsApply(opts.kind))
			);
		return true;
	});
}
