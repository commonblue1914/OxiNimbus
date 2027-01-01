/**
 * Organizational units and delegated administration (`/api/org-units`).
 *
 * A unit administrator manages the people, groups and sub-units of their
 * units and nothing else; the server decides every action, and each DTO
 * says what the caller may do (`can_manage`, `managed_from_above`) so the
 * page offers only what will be accepted. Nothing here grants file access.
 * Design: `docs/architecture/delegated-administration.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	CreateOrgUnitDto,
	CreateOrgUnitUserDto,
	CreatedOrgUnitUserDto,
	OrgAccessDto,
	OrgUnitAdminDto,
	OrgUnitDto,
	OrgUnitTreeDto,
	OrgUnitUserDto,
	OrgUnitUserPageDto,
	UpdateOrgUnitDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	CreateOrgUnitDto,
	CreateOrgUnitUserDto,
	CreatedOrgUnitUserDto,
	OrgAccessDto,
	OrgUnitAdminDto,
	OrgUnitDto,
	OrgUnitTreeDto,
	OrgUnitUserDto,
	OrgUnitUserPageDto,
	UpdateOrgUnitDto
};

const BASE = '/api/org-units';
const enc = encodeURIComponent;

/** A mutation that answers with a body. */
async function send<T>(url: string, method: string, body?: unknown): Promise<T> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return (await res.json()) as T;
}

/** A mutation that answers 204. */
async function sendEmpty(url: string, method: string, body?: unknown): Promise<void> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
}

const NO_ACCESS: OrgAccessDto = { is_tenant_admin: false, can_manage: false, administers: [] };

/**
 * What the caller may administer. The account menu asks this to decide
 * whether to show "Manage organization", so it must never throw: an
 * external user, an app password without the admin area, or a server
 * without the feature all read as "nothing".
 */
export async function fetchOrgAccess(): Promise<OrgAccessDto> {
	try {
		return await apiJson<OrgAccessDto>(`${BASE}/access`, { credentials: 'same-origin' });
	} catch {
		return NO_ACCESS;
	}
}

/** Every unit the caller administers, with the limits in force for each. */
export function fetchOrgTree(): Promise<OrgUnitTreeDto> {
	return apiJson<OrgUnitTreeDto>(BASE, { credentials: 'same-origin' });
}

export function createOrgUnit(dto: CreateOrgUnitDto): Promise<OrgUnitDto> {
	return send<OrgUnitDto>(BASE, 'POST', dto);
}

/**
 * Change a unit's own fields. A key left out is not changed; a limit sent
 * as `null` is removed (the unit then inherits it).
 */
export function updateOrgUnit(id: string, dto: UpdateOrgUnitDto): Promise<OrgUnitDto> {
	return send<OrgUnitDto>(`${BASE}/${enc(id)}`, 'PATCH', dto);
}

/** Move a unit under another; `null` makes it top-level. */
export function moveOrgUnit(id: string, parentId: string | null): Promise<OrgUnitDto> {
	return send<OrgUnitDto>(`${BASE}/${enc(id)}/parent`, 'PUT', { parent_id: parentId });
}

/** Only an empty unit can be deleted; the server answers 409 otherwise. */
export function deleteOrgUnit(id: string): Promise<void> {
	return sendEmpty(`${BASE}/${enc(id)}`, 'DELETE');
}

export function listOrgUnitAdmins(id: string): Promise<OrgUnitAdminDto[]> {
	return apiJson<OrgUnitAdminDto[]>(`${BASE}/${enc(id)}/admins`, { credentials: 'same-origin' });
}

/** Appoint an administrator; answers the unit's administrators now. */
export function addOrgUnitAdmin(id: string, userId: string): Promise<OrgUnitAdminDto[]> {
	return send<OrgUnitAdminDto[]>(`${BASE}/${enc(id)}/admins`, 'POST', { user_id: userId });
}

export function removeOrgUnitAdmin(id: string, userId: string): Promise<void> {
	return sendEmpty(`${BASE}/${enc(id)}/admins/${enc(userId)}`, 'DELETE');
}

export interface OrgUserQuery {
	/** Only people in this unit. */
	unitId?: string;
	/** With `unitId`: the units below it too. */
	includeBelow?: boolean;
	/** People in no unit (organization administrators only). */
	unassigned?: boolean;
	q?: string;
	limit?: number;
	offset?: number;
}

export function listOrgUsers(query: OrgUserQuery = {}): Promise<OrgUnitUserPageDto> {
	const params = new URLSearchParams();
	if (query.unitId) params.set('unit_id', query.unitId);
	if (query.includeBelow) params.set('include_below', 'true');
	if (query.unassigned) params.set('unassigned', 'true');
	if (query.q?.trim()) params.set('q', query.q.trim());
	params.set('limit', String(query.limit ?? 50));
	params.set('offset', String(query.offset ?? 0));
	return apiJson<OrgUnitUserPageDto>(`${BASE}/users?${params}`, { credentials: 'same-origin' });
}

export function createOrgUser(
	unitId: string,
	dto: CreateOrgUnitUserDto
): Promise<CreatedOrgUnitUserDto> {
	return send<CreatedOrgUnitUserDto>(`${BASE}/${enc(unitId)}/users`, 'POST', dto);
}

/** Put a person in a unit; `null` takes them out of every unit. */
export function moveOrgUser(userId: string, unitId: string | null): Promise<OrgUnitUserDto> {
	return send<OrgUnitUserDto>(`${BASE}/users/${enc(userId)}/unit`, 'PUT', { org_unit_id: unitId });
}

/**
 * Turn an account off or on. Turning one off hands its files to
 * `successorId`; a unit administrator must name someone other than
 * themselves, and the server refuses otherwise.
 */
export function setOrgUserActive(
	userId: string,
	active: boolean,
	successorId?: string | null
): Promise<OrgUnitUserDto> {
	const body: { active: boolean; successor_id?: string } = { active };
	if (!active && successorId) body.successor_id = successorId;
	return send<OrgUnitUserDto>(`${BASE}/users/${enc(userId)}/active`, 'PUT', body);
}

/** Set a person's storage; `0` is unlimited (refused under a cap). */
export function setOrgUserQuota(userId: string, quotaBytes: number): Promise<OrgUnitUserDto> {
	return send<OrgUnitUserDto>(`${BASE}/users/${enc(userId)}/quota`, 'PUT', {
		quota_bytes: quotaBytes
	});
}

/** Sign a person out of every browser and device. */
export function signOutOrgUser(userId: string): Promise<void> {
	return sendEmpty(`${BASE}/users/${enc(userId)}/sign-out`, 'POST');
}

/** Confirm an account a unit administrator created. Organization administrators only. */
export function confirmOrgUser(userId: string): Promise<OrgUnitUserDto> {
	return send<OrgUnitUserDto>(`${BASE}/users/${enc(userId)}/confirm`, 'POST');
}

/** Attach a group to a unit; `null` makes it organization-wide. */
export function setGroupOrgUnit(groupId: string, unitId: string | null): Promise<void> {
	return sendEmpty(`/api/groups/${enc(groupId)}/org-unit`, 'PUT', { org_unit_id: unitId });
}

// ── Tree helpers ───────────────────────────────────────────────────────

/** A unit with how deep it sits among the units the caller can see. */
export interface UnitRow {
	unit: OrgUnitDto;
	depth: number;
}

/**
 * The units in tree order (parents before children, siblings by name),
 * each with its depth. A unit whose parent the caller cannot see is a
 * root here: a unit administrator's tree starts at their own units.
 */
export function flattenUnits(units: OrgUnitDto[]): UnitRow[] {
	const ids = new Set(units.map((u) => u.id));
	const children = new Map<string | null, OrgUnitDto[]>();
	for (const u of units) {
		const key = u.parent_id && ids.has(u.parent_id) ? u.parent_id : null;
		const list = children.get(key);
		if (list) list.push(u);
		else children.set(key, [u]);
	}
	for (const list of children.values()) {
		list.sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
	}
	const out: UnitRow[] = [];
	const seen = new Set<string>();
	const walk = (parent: string | null, depth: number) => {
		for (const unit of children.get(parent) ?? []) {
			if (seen.has(unit.id)) continue;
			seen.add(unit.id);
			out.push({ unit, depth });
			walk(unit.id, depth + 1);
		}
	};
	walk(null, 0);
	// The server refuses a parent cycle, but a unit must never vanish from
	// the page if one got through: list whatever the walk did not reach.
	for (const unit of units) {
		if (seen.has(unit.id)) continue;
		seen.add(unit.id);
		out.push({ unit, depth: 0 });
		walk(unit.id, 1);
	}
	return out;
}

/** The ids of a unit and everything below it, among the given units. */
export function subtreeIds(units: OrgUnitDto[], rootId: string): Set<string> {
	const out = new Set<string>([rootId]);
	let grew = true;
	while (grew) {
		grew = false;
		for (const u of units) {
			if (u.parent_id && out.has(u.parent_id) && !out.has(u.id)) {
				out.add(u.id);
				grew = true;
			}
		}
	}
	return out;
}

/** "Sales / East / Boston", as far up as the caller can see. */
export function unitPathLabel(units: OrgUnitDto[], id: string): string {
	const byId = new Map(units.map((u) => [u.id, u]));
	const names: string[] = [];
	const seen = new Set<string>();
	let cursor = byId.get(id);
	while (cursor && !seen.has(cursor.id)) {
		seen.add(cursor.id);
		names.unshift(cursor.name);
		cursor = cursor.parent_id ? byId.get(cursor.parent_id) : undefined;
	}
	return names.join(' / ');
}
