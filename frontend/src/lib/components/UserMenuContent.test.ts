import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/orgUnits', () => ({ fetchOrgAccess: vi.fn() }));
vi.mock('$lib/auth/logout', () => ({ performLogout: vi.fn() }));

import { fetchOrgAccess } from '$lib/api/endpoints/orgUnits';
import { orgAccess } from '$lib/stores/orgAccess.svelte';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import UserMenuContent from './UserMenuContent.svelte';

const access = fetchOrgAccess as unknown as ReturnType<typeof vi.fn>;

function signIn(role: string, isExternal = false) {
	session.me = {
		full: {
			user: {
				id: 'u-1',
				username: 'ana',
				email: 'ana@x.test',
				role,
				is_external: isExternal
			},
			storage_used_bytes: 0,
			storage_quota_bytes: 0
		}
	} as never;
}

function partnerSharing(on: boolean) {
	serverConfig.features = { ...serverConfig.features, partner_sharing: on };
}

beforeEach(() => {
	vi.clearAllMocks();
	orgAccess.reset();
	partnerSharing(false);
});

// A unit administrator is a plain user with an assignment. Keyed on the
// role alone, the menu gave them no way to the pages they administer.
it('offers the organization and group pages to a unit administrator', async () => {
	access.mockResolvedValue({ is_tenant_admin: false, can_manage: true, administers: ['x'] });
	signIn('user');
	render(UserMenuContent);
	const link = await screen.findByTestId('appshell-user-menu-organization-item');
	expect(link.getAttribute('href')).toBe('/organization');
	expect(screen.getByTestId('appshell-user-menu-groups-item')).toBeTruthy();
	// The admin panel stays the organization administrators' own.
	expect(screen.queryByTestId('appshell-user-menu-admin-item')).toBeNull();
});

it('offers neither to someone who administers nothing', async () => {
	access.mockResolvedValue({ is_tenant_admin: false, can_manage: false, administers: [] });
	signIn('user');
	render(UserMenuContent);
	await waitFor(() => expect(access).toHaveBeenCalled());
	expect(screen.queryByTestId('appshell-user-menu-organization-item')).toBeNull();
	expect(screen.queryByTestId('appshell-user-menu-groups-item')).toBeNull();
});

// Neither answer depends on the server: an administrator always may, a
// guest never does. Asking would be a request on every menu for nothing.
it('does not ask the server for an administrator or a guest', async () => {
	signIn('admin');
	const first = render(UserMenuContent);
	expect(screen.getByTestId('appshell-user-menu-organization-item')).toBeTruthy();
	expect(screen.getByTestId('appshell-user-menu-admin-item')).toBeTruthy();
	first.unmount();

	signIn('user', true);
	render(UserMenuContent);
	expect(screen.queryByTestId('appshell-user-menu-organization-item')).toBeNull();
	expect(access).not.toHaveBeenCalled();
});

// Sharing with partner organizations is off unless the operator turned it
// on. The entry shown anyway would lead every member to a page that can
// only say "not available", and would tell them of a feature this server
// does not have.
it('offers partner contacts to a member only where the feature is on', async () => {
	access.mockResolvedValue({ is_tenant_admin: false, can_manage: false, administers: [] });
	signIn('user');
	const off = render(UserMenuContent);
	await waitFor(() => expect(access).toHaveBeenCalled());
	expect(screen.queryByTestId('appshell-user-menu-partners-item')).toBeNull();
	off.unmount();

	partnerSharing(true);
	render(UserMenuContent);
	const link = screen.getByTestId('appshell-user-menu-partners-item');
	// Invitation links from other servers arrive at exactly this address.
	expect(link.getAttribute('href')).toBe('/partners');
	// It is every member's own page: no administrator role is needed.
	expect(screen.queryByTestId('appshell-user-menu-organization-item')).toBeNull();
});

// A guest is refused by the server whatever the switch says, so the entry
// would be a link to a refusal.
it('never offers partner contacts to a guest', () => {
	partnerSharing(true);
	signIn('user', true);
	render(UserMenuContent);
	expect(screen.queryByTestId('appshell-user-menu-partners-item')).toBeNull();
});
