/**
 * What the two "shared by partner organizations" surfaces have in common:
 * the list on `/shared-with-me` (`PartnerSharesPanel`) and the browser at
 * `/partner-shares/{id}/…`.
 *
 * In one place so the two cannot disagree on where a place inside a share
 * lives in the web app, or how a sender is named. (Who gets the feature is
 * `$lib/utils/partnerSharing` and how a refusal is worded is
 * `$lib/utils/partnerErrors`, both shared with the rest of the feature.)
 */
import type { PartnerShareDto, PartnerShareItemDto } from '$lib/api/endpoints/partners';
import { t } from '$lib/i18n/index.svelte';

/** The browser's route, for `resolve(PARTNER_SHARE_ROUTE, partnerShareParams(…))`. */
export const PARTNER_SHARE_ROUTE = '/partner-shares/[id]/[...path]' as const;

/**
 * The route parameters for a place inside a share: nothing after the id
 * is the share's top.
 *
 * Every name is encoded by itself. They come from another organization,
 * so a `?`, `#` or `%` in one must stay part of the name instead of
 * ending the address, and a `/` must not turn one folder into two.
 */
export function partnerShareParams(
	id: string,
	names: readonly string[] = []
): { id: string; path: string } {
	return { id: encodeURIComponent(id), path: names.map(encodeURIComponent).join('/') };
}

/**
 * The names in the browser route's rest parameter, top first.
 *
 * SvelteKit hands the parameter over already decoded (`Q3 plans/100% done`),
 * so the names are taken as they are. Decoding again would throw on a `%`
 * that is simply part of a name.
 */
export function pathNames(rest: string | undefined): string[] {
	return (rest ?? '').split('/').filter((name) => name.length > 0);
}

/** "Ada Lindqvist at Aurora GmbH". */
export function sharedByLabel(share: Pick<PartnerShareDto, 'sender_name' | 'partner_name'>) {
	return t(
		'partner_shares.shared_by',
		{ sender: share.sender_name, partner: share.partner_name },
		'{{sender}} at {{partner}}'
	);
}

/** Whether the person may change what was shared, in words. */
export function accessLabel(canWrite: boolean): string {
	return canWrite
		? t('partner_shares.can_edit', 'Can edit')
		: t('partner_shares.can_view', 'Can view');
}

/**
 * Why a new folder cannot have this name, or `null` when it can. Checked
 * before anything is sent: `/` and `\` would address another place, and
 * `.` and `..` are not names at all.
 */
export function folderNameProblem(name: string): string | null {
	if (name.length === 0) {
		return t('partner_shares.folder_name_empty', 'Enter a name for the folder.');
	}
	if (name === '.' || name === '..' || name.includes('/') || name.includes('\\')) {
		return t(
			'partner_shares.folder_name_invalid',
			'A folder name cannot be "." or "..", and cannot contain / or \\.'
		);
	}
	return null;
}

/**
 * A folder's contents in the order they are listed: folders first, then
 * by name. An item without a name, or a second one of the same name,
 * cannot be told apart or addressed and is left out.
 */
export function sortedItems(children: readonly PartnerShareItemDto[]): PartnerShareItemDto[] {
	const seen = new Set<string>();
	const items = children.filter((child) => {
		if (child.name.length === 0 || seen.has(child.name)) return false;
		seen.add(child.name);
		return true;
	});
	return items.sort(
		(a, b) =>
			Number(b.is_folder) - Number(a.is_folder) ||
			a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }) ||
			(a.name < b.name ? -1 : 1)
	);
}

/**
 * What is in a folder, by name: `true` for a folder, `false` for a file.
 * An upload asks this before it writes, so a file is only ever replaced
 * after the person said so.
 */
export function namesInFolder(children: readonly PartnerShareItemDto[]): Map<string, boolean> {
	return new Map(children.map((child) => [child.name, child.is_folder]));
}
