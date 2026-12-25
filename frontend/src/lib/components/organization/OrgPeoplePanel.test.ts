import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { ui, confirmDialog } = vi.hoisted(() => ({
	ui: { notify: vi.fn() },
	confirmDialog: vi.fn()
}));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
vi.mock('$lib/stores/dialogs.svelte', () => ({ confirmDialog }));
vi.mock('$lib/api/endpoints/orgUnits', () => ({
	createOrgUser: vi.fn(),
	listOrgUsers: vi.fn(),
	moveOrgUser: vi.fn(),
	setOrgUserActive: vi.fn(),
	setOrgUserQuota: vi.fn(),
	signOutOrgUser: vi.fn(),
	flattenUnits: (units: { id: string }[]) => units.map((unit) => ({ unit, depth: 0 })),
	unitPathLabel: (units: { id: string; name: string }[], id: string) =>
		units.find((u) => u.id === id)?.name ?? ''
}));

import {
	createOrgUser,
	listOrgUsers,
	setOrgUserActive,
	type OrgUnitDto,
	type OrgUnitUserDto
} from '$lib/api/endpoints/orgUnits';
import { session } from '$lib/stores/session.svelte';
import OrgPeoplePanel from './OrgPeoplePanel.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

const unit = {
	id: 'east',
	name: 'East',
	parent_id: null,
	admin_count: 1,
	administered_by_you: true,
	child_count: 0,
	created_at: '2026-01-01T00:00:00Z',
	updated_at: '2026-01-01T00:00:00Z',
	group_count: 0,
	managed_from_above: false,
	user_count: 2,
	effective_max_quota_bytes: 2 * 1024 ** 3
} as OrgUnitDto;

function person(id: string, over: Partial<OrgUnitUserDto> = {}): OrgUnitUserDto {
	return {
		id,
		username: id,
		email: `${id}@x.test`,
		active: true,
		administers: [],
		can_manage: true,
		created_at: '2026-01-01T00:00:00Z',
		is_external: false,
		org_unit_id: 'east',
		role: 'user',
		sso_pending: false,
		storage_quota_bytes: 1024 ** 3,
		storage_used_bytes: 0,
		...over
	};
}

function page(users: OrgUnitUserDto[]) {
	return { users, total: users.length, limit: 50, offset: 0 };
}

function mount(isTenantAdmin = false) {
	return render(OrgPeoplePanel, {
		props: { units: [unit], unit, isTenantAdmin, onchanged: vi.fn() }
	});
}

beforeEach(() => {
	vi.clearAllMocks();
	session.me = {
		full: { user: { id: 'me', username: 'ana', email: 'ana@x.test', role: 'user' } }
	} as never;
});

// The server marks who the caller may act on. A peer administrator or the
// caller's own row comes back without `can_manage`, and offering a menu
// there would only produce refusals.
it('gives a row a menu only when the server says the caller may manage it', async () => {
	m(listOrgUsers).mockResolvedValue(page([person('ben'), person('fay', { can_manage: false })]));
	mount();
	await screen.findByTestId('org-person-ben');
	expect(screen.getByTestId('org-person-actions-ben')).toBeTruthy();
	expect(screen.queryByTestId('org-person-actions-fay')).toBeNull();
});

// Turning an account off hands its files to someone. A unit administrator
// must name that person and can never be it: administering gives no file
// access. The dialog must not send the request without a pick (the server
// would refuse with 400), and must say why inside the dialog.
it('asks a unit administrator for a successor before turning an account off', async () => {
	m(listOrgUsers).mockResolvedValue(page([person('ben')]));
	mount();
	await fireEvent.click(await screen.findByTestId('org-person-actions-ben'));
	await fireEvent.click(await screen.findByText('Turn account off'));

	await fireEvent.click(await screen.findByTestId('org-turn-off-submit'));
	expect((await screen.findByTestId('org-turn-off-error')).textContent).toContain(
		'Choose who looks after their files'
	);
	expect(setOrgUserActive).not.toHaveBeenCalled();
	expect(ui.notify).not.toHaveBeenCalled();

	// Pick one: the search never offers the person being turned off or the
	// caller, whatever the server lists.
	m(listOrgUsers).mockResolvedValue(page([person('ben'), person('me'), person('cho')]));
	await fireEvent.input(screen.getByTestId('org-successor-picker-input'), {
		target: { value: 'c' }
	});
	await fireEvent.click(await screen.findByTestId('org-successor-picker-opt-cho'));
	expect(screen.queryByTestId('org-successor-picker-opt-ben')).toBeNull();
	expect(screen.queryByTestId('org-successor-picker-opt-me')).toBeNull();

	m(setOrgUserActive).mockResolvedValue(person('ben', { active: false }));
	await fireEvent.click(screen.getByTestId('org-turn-off-submit'));
	await waitFor(() => expect(setOrgUserActive).toHaveBeenCalledWith('ben', false, 'cho'));
});

it('lets an organization administrator turn an account off without naming anyone', async () => {
	m(listOrgUsers).mockResolvedValue(page([person('ben')]));
	m(setOrgUserActive).mockResolvedValue(person('ben', { active: false }));
	mount(true);
	await fireEvent.click(await screen.findByTestId('org-person-actions-ben'));
	await fireEvent.click(await screen.findByText('Turn account off'));
	await fireEvent.click(await screen.findByTestId('org-turn-off-submit'));
	await waitFor(() => expect(setOrgUserActive).toHaveBeenCalledWith('ben', false, undefined));
});

// A refused creation (a name that is taken, storage above the unit's
// limit) stays in the form with what was typed.
it('keeps a refused new person inside the dialog', async () => {
	m(listOrgUsers).mockResolvedValue(page([]));
	m(createOrgUser).mockRejectedValue(new Error('Storage is above the limit for this unit'));
	mount();
	await fireEvent.click(await screen.findByTestId('org-people-add-btn'));
	await fireEvent.input(screen.getByTestId('org-person-create-username'), {
		target: { value: 'gus' }
	});
	await fireEvent.input(screen.getByTestId('org-person-create-password'), {
		target: { value: 'a-long-first-password' }
	});
	await fireEvent.input(screen.getByTestId('org-person-create-quota'), { target: { value: '5' } });
	await fireEvent.submit(screen.getByTestId('org-person-create-form'));

	expect((await screen.findByTestId('org-person-create-error')).textContent).toContain(
		'above the limit'
	);
	expect(createOrgUser).toHaveBeenCalledWith('east', {
		username: 'gus',
		email: null,
		password: 'a-long-first-password',
		quota_bytes: 5 * 1024 ** 3
	});
	expect((screen.getByTestId('org-person-create-username') as HTMLInputElement).value).toBe('gus');
	expect(ui.notify).not.toHaveBeenCalled();
});

it('leaves storage to the unit when none is typed', async () => {
	m(listOrgUsers).mockResolvedValue(page([]));
	m(createOrgUser).mockResolvedValue(person('gus'));
	mount();
	await fireEvent.click(await screen.findByTestId('org-people-add-btn'));
	await fireEvent.input(screen.getByTestId('org-person-create-username'), {
		target: { value: 'gus' }
	});
	await fireEvent.input(screen.getByTestId('org-person-create-password'), {
		target: { value: 'a-long-first-password' }
	});
	await fireEvent.submit(screen.getByTestId('org-person-create-form'));
	await waitFor(() =>
		expect(createOrgUser).toHaveBeenCalledWith(
			'east',
			expect.objectContaining({ quota_bytes: null })
		)
	);
});
