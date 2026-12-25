import { it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/endpoints/orgUnits', () => ({ fetchOrgAccess: vi.fn() }));

import { fetchOrgAccess } from '$lib/api/endpoints/orgUnits';
import { orgAccess } from './orgAccess.svelte';

const m = fetchOrgAccess as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	orgAccess.reset();
});

// A unit administrator is a plain user: the role says nothing, so the menu
// link depends on this answer alone.
it('is on for someone who administers a unit', async () => {
	m.mockResolvedValue({ is_tenant_admin: false, can_manage: true, administers: ['u1'] });
	expect(await orgAccess.refresh()).toBe(true);
	expect(orgAccess.enabled).toBe(true);
});

it('is off for someone who administers nothing', async () => {
	m.mockResolvedValue({ is_tenant_admin: false, can_manage: false, administers: [] });
	expect(await orgAccess.refresh()).toBe(false);
	expect(orgAccess.enabled).toBe(false);
});

// Pin: the previous person's answer must not survive a sign-out in the same
// tab, or the next person would be offered an organization page they cannot
// open.
it('forgets the answer on reset', async () => {
	m.mockResolvedValue({ is_tenant_admin: false, can_manage: true, administers: ['u1'] });
	await orgAccess.refresh();
	orgAccess.reset();
	expect(orgAccess.enabled).toBe(false);
});
