import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', () => ({
	apiFetch: vi.fn(),
	apiJson: vi.fn(),
	apiErrorFromResponse: vi.fn(async () => new Error('refused'))
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { apiFetch, apiJson } from '$lib/api/client';
import {
	addOrgUnitAdmin,
	createOrgUser,
	deleteOrgUnit,
	fetchOrgAccess,
	flattenUnits,
	listOrgUsers,
	moveOrgUnit,
	moveOrgUser,
	setGroupOrgUnit,
	setOrgUserActive,
	setOrgUserQuota,
	signOutOrgUser,
	subtreeIds,
	unitPathLabel,
	updateOrgUnit,
	type OrgUnitDto
} from './orgUnits';

const fetchMock = apiFetch as unknown as ReturnType<typeof vi.fn>;
const jsonMock = apiJson as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => vi.clearAllMocks());

function unit(id: string, name: string, parent: string | null = null): OrgUnitDto {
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
		user_count: 0
	};
}

function lastCall(): {
	url: string;
	method: string;
	body: unknown;
	headers: Record<string, string>;
} {
	const [url, init] = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
	return {
		url,
		method: init.method,
		body: init.body === undefined ? undefined : JSON.parse(init.body),
		headers: init.headers
	};
}

describe('organization access', () => {
	// The account menu asks this on every open. A refusal (an external
	// user, an app password without the admin area, an older server) must
	// read as "no link", never as an error that breaks the menu.
	it('reads any failure as no access instead of throwing', async () => {
		jsonMock.mockRejectedValueOnce(new Error('403'));
		expect(await fetchOrgAccess()).toEqual({
			is_tenant_admin: false,
			can_manage: false,
			administers: []
		});
	});

	it('passes the answer through', async () => {
		jsonMock.mockResolvedValueOnce({
			is_tenant_admin: false,
			can_manage: true,
			administers: ['u1']
		});
		expect((await fetchOrgAccess()).can_manage).toBe(true);
		expect(jsonMock).toHaveBeenCalledWith('/api/org-units/access', expect.anything());
	});
});

describe('unit wrappers', () => {
	beforeEach(() => {
		fetchMock.mockResolvedValue({ ok: true, json: async () => ({}) });
	});

	// The server reads an absent key as "no change" and `null` as "remove
	// the limit". Dropping the null (JSON.stringify of undefined) would
	// make "inherit" impossible to save.
	it('sends a removed limit as null and leaves other keys out', async () => {
		await updateOrgUnit('u1', { max_quota_bytes: null });
		const call = lastCall();
		expect(call.url).toBe('/api/org-units/u1');
		expect(call.method).toBe('PATCH');
		expect(call.body).toEqual({ max_quota_bytes: null });
		expect(call.headers['X-CSRF-Token']).toBe('t');
	});

	it('moves a unit under a parent, or to the top with null', async () => {
		await moveOrgUnit('u1', 'p1');
		expect(lastCall()).toMatchObject({
			url: '/api/org-units/u1/parent',
			method: 'PUT',
			body: { parent_id: 'p1' }
		});
		await moveOrgUnit('u1', null);
		expect(lastCall().body).toEqual({ parent_id: null });
	});

	it('deletes, appoints and signs out at their own addresses', async () => {
		await deleteOrgUnit('u1');
		expect(lastCall()).toMatchObject({ url: '/api/org-units/u1', method: 'DELETE' });
		await addOrgUnitAdmin('u1', 'p9');
		expect(lastCall()).toMatchObject({
			url: '/api/org-units/u1/admins',
			method: 'POST',
			body: { user_id: 'p9' }
		});
		await signOutOrgUser('p9');
		expect(lastCall()).toMatchObject({ url: '/api/org-units/users/p9/sign-out', method: 'POST' });
	});

	it('throws the server refusal', async () => {
		fetchMock.mockResolvedValue({ ok: false });
		await expect(deleteOrgUnit('u1')).rejects.toThrow('refused');
	});
});

describe('people wrappers', () => {
	beforeEach(() => {
		fetchMock.mockResolvedValue({ ok: true, json: async () => ({}) });
	});

	it('builds the people query from what was asked', async () => {
		jsonMock.mockResolvedValue({ users: [], total: 0, limit: 50, offset: 0 });
		await listOrgUsers({ unitId: 'u1', includeBelow: true, q: ' ana ' });
		expect(jsonMock.mock.calls[0][0]).toBe(
			'/api/org-units/users?unit_id=u1&include_below=true&q=ana&limit=50&offset=0'
		);
		await listOrgUsers({ unassigned: true, limit: 20, offset: 40 });
		expect(jsonMock.mock.calls[1][0]).toBe(
			'/api/org-units/users?unassigned=true&limit=20&offset=40'
		);
	});

	// Turning an account off hands its files to the successor. Sending one
	// when turning an account ON is refused by the server (400), so the
	// wrapper must not carry a stale pick over.
	it('names the successor only when turning an account off', async () => {
		await setOrgUserActive('p1', false, 'p2');
		expect(lastCall()).toMatchObject({
			url: '/api/org-units/users/p1/active',
			method: 'PUT',
			body: { active: false, successor_id: 'p2' }
		});
		await setOrgUserActive('p1', true, 'p2');
		expect(lastCall().body).toEqual({ active: true });
		await setOrgUserActive('p1', false);
		expect(lastCall().body).toEqual({ active: false });
	});

	it('creates in a unit, moves between units and sets storage', async () => {
		await createOrgUser('u1', { username: 'gus', password: 'pw' });
		expect(lastCall()).toMatchObject({ url: '/api/org-units/u1/users', method: 'POST' });
		await moveOrgUser('p1', 'u2');
		expect(lastCall()).toMatchObject({
			url: '/api/org-units/users/p1/unit',
			body: { org_unit_id: 'u2' }
		});
		await moveOrgUser('p1', null);
		expect(lastCall().body).toEqual({ org_unit_id: null });
		await setOrgUserQuota('p1', 0);
		expect(lastCall()).toMatchObject({
			url: '/api/org-units/users/p1/quota',
			body: { quota_bytes: 0 }
		});
	});

	it('attaches a group to a unit, or frees it with null', async () => {
		await setGroupOrgUnit('g1', 'u1');
		expect(lastCall()).toMatchObject({
			url: '/api/groups/g1/org-unit',
			method: 'PUT',
			body: { org_unit_id: 'u1' }
		});
		await setGroupOrgUnit('g1', null);
		expect(lastCall().body).toEqual({ org_unit_id: null });
	});
});

describe('tree helpers', () => {
	const units = [
		unit('w', 'West', 's'),
		unit('s', 'Sales'),
		unit('b', 'Boston', 'e'),
		unit('e', 'east', 's'),
		unit('g', 'Engineering')
	];

	it('orders parents before children and siblings by name, whatever the case', () => {
		expect(flattenUnits(units).map((r) => `${'  '.repeat(r.depth)}${r.unit.name}`)).toEqual([
			'Engineering',
			'Sales',
			'  east',
			'    Boston',
			'  West'
		]);
	});

	// A unit administrator of East gets East and Boston only: East's parent
	// is not in the answer. It must still be listed, as a root, or their
	// whole tree would be empty.
	it('treats a unit whose parent is not visible as a root', () => {
		const visible = [unit('b', 'Boston', 'e'), unit('e', 'East', 's')];
		expect(flattenUnits(visible).map((r) => [r.unit.name, r.depth])).toEqual([
			['East', 0],
			['Boston', 1]
		]);
		expect(unitPathLabel(visible, 'b')).toBe('East / Boston');
	});

	// The server refuses a cycle; if one ever got through, the units must
	// still be listed (once each) and nothing may spin.
	it('lists every unit once and does not loop on a parent cycle', () => {
		const loop = [unit('a', 'A', 'b'), unit('b', 'B', 'a')];
		expect(flattenUnits(loop).map((r) => r.unit.id)).toEqual(['a', 'b']);
		expect(unitPathLabel(loop, 'a')).toBe('B / A');
	});

	it('collects a unit and everything below it', () => {
		expect([...subtreeIds(units, 's')].sort()).toEqual(['b', 'e', 's', 'w']);
		expect([...subtreeIds(units, 'g')]).toEqual(['g']);
	});
});
