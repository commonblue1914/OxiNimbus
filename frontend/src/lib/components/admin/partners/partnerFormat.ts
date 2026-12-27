/**
 * Wording and date helpers shared by the parts of the administrator's
 * "Partner organizations" card (`../PartnerOrganizationsCard.svelte`), so
 * the list, the forms and the dialogs describe a partner the same way.
 */
import type { PartnerDto } from '$lib/api/endpoints/partners';
import { t } from '$lib/i18n/index.svelte';

/** How a partner stands now, as the list shows it. */
export type PartnerState = 'active' | 'suspended' | 'ended';

/**
 * `suspended` is the administrator's own switch and wins. Otherwise a
 * partner the server no longer calls usable has passed its end date.
 */
export function partnerState(p: Pick<PartnerDto, 'status' | 'usable'>): PartnerState {
	if (p.status === 'suspended') return 'suspended';
	return p.usable ? 'active' : 'ended';
}

export function partnerStateLabel(state: PartnerState): string {
	switch (state) {
		case 'active':
			return t('admin.partners.state_active', 'Active');
		case 'suspended':
			return t('admin.partners.state_suspended', 'Suspended');
		case 'ended':
			return t('admin.partners.state_ended', 'Ended');
	}
}

/**
 * What went wrong the last time the partner's server was asked to describe
 * itself, in words, or `null` when nothing did. The server sends a short
 * code; one this screen does not know yet still reads as a failed check
 * rather than as nothing.
 */
export function lastCheckProblem(code: string | null | undefined): string | null {
	switch (code ?? '') {
		case '':
			return null;
		case 'unreachable':
			return t('admin.partners.problem_unreachable', 'Did not answer the last check');
		case 'not_ocm':
			return t('admin.partners.problem_no_sharing', 'Does not offer sharing between organizations');
		case 'old_protocol':
			return t(
				'admin.partners.problem_old_protocol',
				'Uses an older version of the sharing protocol that is not supported'
			);
		case 'no_invites':
			return t(
				'admin.partners.problem_no_invites',
				'Does not offer invitations between organizations, which OxiNimbus needs'
			);
		default:
			return t('admin.partners.problem_other', 'The last check failed');
	}
}

const DAY = /^(\d{4})-(\d{2})-(\d{2})$/;

/**
 * The last moment of a day picked in a date field (`YYYY-MM-DD`), in the
 * administrator's own time zone, as the ISO time the server takes. `null`
 * for an empty or unreadable field: no end date.
 *
 * The end of the day, not its start (`expiryToIso` in `utils/dateInput`):
 * "ends on the 31st" must still work on the 31st.
 */
export function endOfDayIso(day: string): string | null {
	const m = DAY.exec(day.trim());
	if (!m) return null;
	const [year, month, date] = [Number(m[1]), Number(m[2]), Number(m[3])];
	const end = new Date(year, month - 1, date, 23, 59, 59, 999);
	// `Date` rolls a day that does not exist (31 February) into the next
	// month instead of refusing it; that is not the day that was asked for.
	if (end.getMonth() !== month - 1 || end.getDate() !== date) return null;
	return end.toISOString();
}

/**
 * Why a date field's content cannot be an end date, or `null` when it can
 * (a day `endOfDayIso` reads, or nothing at all).
 *
 * Asked before a partner is saved, because `endOfDayIso` answers `null`
 * for what it cannot read and `null` means "no end date": a year typed
 * with a digit too many (`20271-03-31`, which a date field accepts) would
 * otherwise be saved as an approval that never ends, without a word.
 */
export function endDayProblem(day: string): string | null {
	if (day.trim() === '' || endOfDayIso(day) !== null) return null;
	return t(
		'admin.partners.end_unreadable',
		'That end date cannot be used. Pick a day, or empty the field for no end date.'
	);
}

/** The day an end date falls on, for a date field (`''`: no end date). */
export function dayOf(iso: string | null | undefined): string {
	if (!iso) return '';
	const d = new Date(iso);
	if (Number.isNaN(d.getTime())) return '';
	const two = (n: number) => String(n).padStart(2, '0');
	return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}
