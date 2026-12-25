import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { ui, promptDialog } = vi.hoisted(() => ({ ui: { notify: vi.fn() }, promptDialog: vi.fn() }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
vi.mock('$lib/stores/dialogs.svelte', () => ({ promptDialog }));
vi.mock('$lib/api/endpoints/groups', () => ({
	INTERNAL_GROUP_ID: '00000000-0000-0000-0000-000000000001',
	createGroup: vi.fn(),
	deleteGroup: vi.fn(),
	addGroupMember: vi.fn(),
	addUserMember: vi.fn(),
	groupDescription: (g: { description?: string | null }) => g.description ?? null,
	groupDisplayName: (g: { name: string }) => g.name,
	groupIconName: () => 'fa-users',
	listGroupsPage: vi.fn(),
	listMembers: vi.fn(),
	removeGroupMember: vi.fn(),
	removeUserMember: vi.fn(),
	renameGroup: vi.fn()
}));
vi.mock('$lib/api/endpoints/orgUnits', () => ({
	fetchOrgTree: vi.fn(),
	flattenUnits: (units: { id: string; name: string }[]) =>
		units.map((unit) => ({ unit, depth: 0 })),
	unitPathLabel: (units: { id: string; name: string }[], id: string) =>
		units.find((u) => u.id === id)?.name ?? ''
}));
vi.mock('$lib/api/endpoints/recipients', () => ({
	ensureResolvers: vi.fn(),
	resolveRecipient: (_t: string, id: string) => ({ id, label: id }),
	searchRecipients: vi.fn(async () => [])
}));

import { listGroupsPage, createGroup, listMembers } from '$lib/api/endpoints/groups';
import { fetchOrgTree } from '$lib/api/endpoints/orgUnits';
import GroupsPage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	m(listMembers).mockResolvedValue([]);
	// An organization without units: the page is what it was before units.
	m(fetchOrgTree).mockResolvedValue({ is_tenant_admin: true, units: [] });
});

it('renders groups returned by the API', async () => {
	m(listGroupsPage).mockResolvedValue({
		items: [{ id: 'g1', name: 'Engineers', member_count: 2 }],
		total: 1
	});
	render(GroupsPage);
	await waitFor(() => expect(listGroupsPage).toHaveBeenCalled());
	await waitFor(() => expect(screen.getByText('Engineers')).toBeTruthy());
});

it('creates a new group', async () => {
	m(listGroupsPage).mockResolvedValue({ items: [], total: 0 });
	m(createGroup).mockResolvedValue(undefined);
	// `promptDialog` callers migrated to the inline-error UX pattern pass
	// `action: async (name) => createGroup(name.trim())` instead of
	// running the mutation outside the await. Simulate the real
	// `dialogs.resolve` flow by invoking `opts.action` with the
	// submitted value. See `frontend/AGENTS.md § Dialog error UX`.
	promptDialog.mockImplementation(async (opts) => {
		if (opts.action) await opts.action('New Team');
		return 'New Team';
	});
	render(GroupsPage);
	await waitFor(() => expect(listGroupsPage).toHaveBeenCalled());
	await fireEvent.click(screen.getByTestId('groups-create-btn'));
	await waitFor(() => expect(createGroup).toHaveBeenCalledWith('New Team'));
});

// A unit administrator's group must belong to one of their units: the
// server refuses a group for the whole organization from them (403). With
// the one-field prompt they could never create one, so once units exist
// the page asks where the group belongs and sends the unit along.
it('sends the unit when a unit administrator creates a group', async () => {
	m(listGroupsPage).mockResolvedValue({ items: [], total: 0 });
	m(fetchOrgTree).mockResolvedValue({
		is_tenant_admin: false,
		units: [{ id: 'u1', name: 'East', parent_id: null }]
	});
	m(createGroup).mockResolvedValue(undefined);
	render(GroupsPage);
	await waitFor(() => expect(screen.getByTestId('groups-unit-filter')).toBeTruthy());
	await fireEvent.click(screen.getByTestId('groups-create-btn'));
	// No "whole organization" choice for them: the first unit is preselected.
	const select = screen.getByTestId('groups-create-unit') as HTMLSelectElement;
	expect([...select.options].map((o) => o.value)).toEqual(['u1']);
	await fireEvent.input(screen.getByTestId('groups-create-name'), {
		target: { value: ' East team ' }
	});
	await fireEvent.submit(screen.getByTestId('groups-create-form'));
	await waitFor(() => expect(createGroup).toHaveBeenCalledWith('East team', null, 'u1'));
	expect(promptDialog).not.toHaveBeenCalled();
});

// The refusal belongs in the form that asked, not in a toast behind it.
it('keeps a refused creation inside the dialog', async () => {
	m(listGroupsPage).mockResolvedValue({ items: [], total: 0 });
	m(fetchOrgTree).mockResolvedValue({
		is_tenant_admin: true,
		units: [{ id: 'u1', name: 'East', parent_id: null }]
	});
	m(createGroup).mockRejectedValue(new Error('A group with this name already exists'));
	render(GroupsPage);
	await waitFor(() => expect(screen.getByTestId('groups-unit-filter')).toBeTruthy());
	await fireEvent.click(screen.getByTestId('groups-create-btn'));
	await fireEvent.input(screen.getByTestId('groups-create-name'), { target: { value: 'East' } });
	await fireEvent.submit(screen.getByTestId('groups-create-form'));
	await waitFor(() =>
		expect(screen.getByTestId('groups-create-error').textContent).toContain('already exists')
	);
	expect(ui.notify).not.toHaveBeenCalled();
});

it('shows which unit a group belongs to and filters by unit', async () => {
	m(listGroupsPage).mockResolvedValue({
		items: [{ id: 'g1', name: 'East team', member_count: 0, org_unit_id: 'u1' }],
		total: 1
	});
	m(fetchOrgTree).mockResolvedValue({
		is_tenant_admin: true,
		units: [{ id: 'u1', name: 'East', parent_id: null }]
	});
	render(GroupsPage);
	await waitFor(() => expect(screen.getByTestId('groups-unit-g1').textContent).toBe('East'));
	await fireEvent.change(screen.getByTestId('groups-unit-filter'), { target: { value: 'u1' } });
	await waitFor(() => expect(listGroupsPage).toHaveBeenLastCalledWith(50, 0, undefined, 'u1'));
});
