import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { pageState, goto } = vi.hoisted(() => ({
	pageState: { page: { url: new URL('http://localhost/organization'), params: {} } },
	goto: vi.fn()
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/stores/dialogs.svelte', () => ({ confirmDialog: vi.fn(), formDialog: vi.fn() }));
vi.mock('$lib/api/endpoints/orgUnits', async (original) => {
	const real = await original<typeof import('$lib/api/endpoints/orgUnits')>();
	return {
		// The tree helpers are pure: keep them, mock only the requests.
		flattenUnits: real.flattenUnits,
		subtreeIds: real.subtreeIds,
		unitPathLabel: real.unitPathLabel,
		fetchOrgTree: vi.fn(),
		createOrgUnit: vi.fn(),
		deleteOrgUnit: vi.fn(),
		moveOrgUnit: vi.fn(),
		updateOrgUnit: vi.fn(),
		listOrgUsers: vi.fn(async () => ({ users: [], total: 0, limit: 50, offset: 0 })),
		listOrgUnitAdmins: vi.fn(async () => []),
		addOrgUnitAdmin: vi.fn(),
		removeOrgUnitAdmin: vi.fn(),
		createOrgUser: vi.fn(),
		moveOrgUser: vi.fn(),
		setOrgUserActive: vi.fn(),
		setOrgUserQuota: vi.fn(),
		signOutOrgUser: vi.fn(),
		setGroupOrgUnit: vi.fn()
	};
});
vi.mock('$lib/api/endpoints/groups', () => ({
	createGroup: vi.fn(),
	deleteGroup: vi.fn(),
	renameGroup: vi.fn(),
	listGroupsPage: vi.fn(async () => ({ items: [], total: 0 }))
}));

import { ApiError } from '$lib/api/client';
import { createOrgUnit, fetchOrgTree, type OrgUnitDto } from '$lib/api/endpoints/orgUnits';
import OrganizationPage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function unit(id: string, name: string, parent: string | null, over: Partial<OrgUnitDto> = {}) {
	return {
		id,
		name,
		parent_id: parent,
		admin_count: 0,
		administered_by_you: false,
		child_count: 0,
		created_at: '2026-01-01T00:00:00Z',
		updated_at: '2026-01-01T00:00:00Z',
		group_count: 0,
		managed_from_above: true,
		user_count: 0,
		...over
	} as OrgUnitDto;
}

/** What a unit administrator of East gets: East (their own) and Boston below it. */
const eastTree = {
	is_tenant_admin: false,
	unassigned_user_count: null,
	units: [
		// East's parent (Sales) is not in the answer: not theirs to see.
		unit('east', 'East', 'sales', { administered_by_you: true, managed_from_above: false }),
		unit('boston', 'Boston', 'east')
	]
};

function at(search: string) {
	pageState.page.url = new URL(`http://localhost/organization${search}`);
}

beforeEach(() => {
	vi.clearAllMocks();
	at('');
});

// Someone who administers nothing gets a plain explanation, not a broken
// page or an error toast: the link is hidden for them, but the address can
// still be typed.
it('explains itself to someone who administers nothing', async () => {
	m(fetchOrgTree).mockRejectedValue(new ApiError(403, 'Forbidden', '/api/org-units'));
	render(OrganizationPage);
	expect(await screen.findByText('Nothing to manage here')).toBeTruthy();
	expect(screen.queryByTestId('org-unit-create-btn')).toBeNull();
});

it('lands on the first unit when the address names none', async () => {
	m(fetchOrgTree).mockResolvedValue(eastTree);
	render(OrganizationPage);
	await waitFor(() =>
		expect(goto).toHaveBeenCalledWith('/organization?unit=east', expect.anything())
	);
});

// A unit administrator's own unit is managed from above: they can rename
// it, but moving and deleting it (like its limit and its administrators)
// would widen or dissolve their own circle. The menu says so instead of
// offering an action the server refuses.
it('does not offer a unit administrator to move or delete their own unit', async () => {
	m(fetchOrgTree).mockResolvedValue(eastTree);
	at('?unit=east');
	render(OrganizationPage);
	expect((await screen.findByTestId('org-unit-title')).textContent).toBe('East');
	expect(screen.getByTestId('org-unit-own-note')).toBeTruthy();
	await fireEvent.click(screen.getByTestId('org-unit-actions'));
	expect((await screen.findByTestId('org-unit-actions-edit')).hasAttribute('disabled')).toBe(false);
	expect(screen.getByTestId('org-unit-actions-move').hasAttribute('disabled')).toBe(true);
	expect(screen.getByTestId('org-unit-actions-delete').hasAttribute('disabled')).toBe(true);
});

it('offers both for a unit below their own', async () => {
	m(fetchOrgTree).mockResolvedValue(eastTree);
	at('?unit=boston');
	render(OrganizationPage);
	await screen.findByTestId('org-unit-title');
	await fireEvent.click(screen.getByTestId('org-unit-actions'));
	expect((await screen.findByTestId('org-unit-actions-move')).hasAttribute('disabled')).toBe(false);
	expect(screen.getByTestId('org-unit-actions-delete').hasAttribute('disabled')).toBe(false);
});

// Top-level units are the organization administrators' to create. A unit
// administrator's new unit always goes inside one of theirs, so the form
// has no "Top level" for them and sends the parent.
it("creates a unit administrator's new unit inside one of their units", async () => {
	m(fetchOrgTree).mockResolvedValue(eastTree);
	m(createOrgUnit).mockResolvedValue(unit('quincy', 'Quincy', 'boston'));
	at('?unit=boston');
	render(OrganizationPage);
	await fireEvent.click(await screen.findByTestId('org-unit-create-btn'));
	const parent = screen.getByTestId('org-unit-create-parent') as HTMLSelectElement;
	expect([...parent.options].map((o) => o.value)).toEqual(['east', 'boston']);
	expect(parent.value).toBe('boston');
	await fireEvent.input(screen.getByTestId('org-unit-create-name'), {
		target: { value: ' Quincy ' }
	});
	await fireEvent.submit(screen.getByTestId('org-unit-create-form'));
	await waitFor(() =>
		expect(createOrgUnit).toHaveBeenCalledWith({
			name: 'Quincy',
			description: null,
			parent_id: 'boston'
		})
	);
});

it('keeps a refused new unit inside the dialog', async () => {
	m(fetchOrgTree).mockResolvedValue({ is_tenant_admin: true, unassigned_user_count: 3, units: [] });
	m(createOrgUnit).mockRejectedValue(new Error('A unit with this name already exists here'));
	render(OrganizationPage);
	await fireEvent.click(await screen.findByTestId('org-unit-create-btn'));
	// An organization administrator may create at the top.
	const parent = screen.getByTestId('org-unit-create-parent') as HTMLSelectElement;
	expect([...parent.options].map((o) => o.value)).toEqual(['']);
	await fireEvent.input(screen.getByTestId('org-unit-create-name'), { target: { value: 'Sales' } });
	await fireEvent.submit(screen.getByTestId('org-unit-create-form'));
	expect((await screen.findByTestId('org-unit-create-error')).textContent).toContain(
		'already exists'
	);
});

// People in no unit are the organization administrators' alone: the row is
// not drawn for a unit administrator (the server refuses the list, 403).
it('shows people in no unit to organization administrators only', async () => {
	m(fetchOrgTree).mockResolvedValue(eastTree);
	const first = render(OrganizationPage);
	await screen.findByTestId('org-unit-east');
	expect(screen.queryByTestId('org-unit-unassigned')).toBeNull();
	first.unmount();

	m(fetchOrgTree).mockResolvedValue({
		is_tenant_admin: true,
		unassigned_user_count: 3,
		units: [unit('sales', 'Sales', null)]
	});
	render(OrganizationPage);
	expect((await screen.findByTestId('org-unit-unassigned')).textContent).toContain('3');
});
