/**
 * Vaults (`/api/vault/{drives,folders,files,items}`): the doors for what
 * is inside a vault.
 *
 * Everything that crosses here is already encrypted. Names travel as
 * `enc_meta`, file bytes in the vault file layout; the server checks
 * sizes and that a file's header names the right vault, and can read
 * none of it. The encrypting and opening is `lib/vault/vaultFiles.ts`.
 * Design: `docs/architecture/vault-drives.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	AddVaultMemberDto,
	AdoptVaultKeyDto,
	CreateVaultDriveDto,
	CreateVaultFolderDto,
	PutVaultKeyPinDto,
	RotateVaultKeyDto,
	UpdateVaultItemDto,
	VaultDriveDto,
	VaultItemDto,
	VaultKeyPinDto,
	VaultMemberDto,
	VaultMembersDto,
	VaultPersonKeysDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	AddVaultMemberDto,
	AdoptVaultKeyDto,
	CreateVaultDriveDto,
	CreateVaultFolderDto,
	PutVaultKeyPinDto,
	RotateVaultKeyDto,
	UpdateVaultItemDto,
	VaultDriveDto,
	VaultItemDto,
	VaultKeyPinDto,
	VaultMemberDto,
	VaultMembersDto,
	VaultPersonKeysDto
};

export type VaultItemKind = 'file' | 'folder';

const BASE = '/api/vault';

async function sendJson(url: string, method: string, body: unknown): Promise<Response> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return res;
}

/** The caller's vaults, each with the caller's wrapped copy of its key. */
export function fetchVaultDrives(): Promise<VaultDriveDto[]> {
	return apiJson<VaultDriveDto[]>(`${BASE}/drives`, { credentials: 'same-origin' });
}

/** @throws ApiError 409 when the id is taken: make a new one and try again. */
export async function createVaultDrive(drive: CreateVaultDriveDto): Promise<VaultDriveDto> {
	return (await sendJson(`${BASE}/drives`, 'POST', drive)).json();
}

/** Folders first, then files. Names are inside each item's `enc_meta`. */
export function fetchVaultChildren(folderId: string): Promise<VaultItemDto[]> {
	return apiJson<VaultItemDto[]>(`${BASE}/folders/${encodeURIComponent(folderId)}/children`, {
		credentials: 'same-origin'
	});
}

export async function createVaultFolder(folder: CreateVaultFolderDto): Promise<VaultItemDto> {
	return (await sendJson(`${BASE}/folders`, 'POST', folder)).json();
}

/**
 * Store one encrypted file, whole.
 *
 * @throws ApiError 413 when it is larger than the server takes in one
 *   request, 507 when the vault is over its storage limit.
 */
export async function uploadVaultFile(file: {
	id: string;
	parentId: string;
	keyVersion: number;
	/** Base64: the encrypted name, type, size and date. */
	encMeta: string;
	sealed: Blob;
}): Promise<VaultItemDto> {
	const query = new URLSearchParams({
		id: file.id,
		parent_id: file.parentId,
		key_version: String(file.keyVersion)
	});
	const res = await apiFetch(`${BASE}/files?${query}`, {
		method: 'POST',
		credentials: 'same-origin',
		headers: {
			'Content-Type': 'application/octet-stream',
			'X-OxiCloud-Vault-Meta': file.encMeta,
			...getCsrfHeaders()
		},
		body: file.sealed
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return res.json();
}

/** The file as stored: still encrypted. */
export async function fetchVaultFile(id: string): Promise<Blob> {
	const res = await apiFetch(`${BASE}/files/${encodeURIComponent(id)}/content`, {
		credentials: 'same-origin'
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return res.blob();
}

/** Rename (new `enc_meta`), move (`parent_id` too), or both. */
export async function updateVaultItem(
	kind: VaultItemKind,
	id: string,
	change: UpdateVaultItemDto
): Promise<void> {
	await sendJson(`${BASE}/items/${kind}/${encodeURIComponent(id)}`, 'PATCH', change);
}

/** For good: a vault has no trash. A folder goes with everything in it. */
export async function deleteVaultItem(kind: VaultItemKind, id: string): Promise<void> {
	const res = await apiFetch(`${BASE}/items/${kind}/${encodeURIComponent(id)}`, {
		method: 'DELETE',
		credentials: 'same-origin',
		headers: getCsrfHeaders()
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
}

// ── people in a vault ───────────────────────────────────────────────────
// What is done with these, and what is checked before: `lib/vault/vaultPeople.ts`.

async function sendEmpty(url: string, method: string): Promise<void> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: getCsrfHeaders()
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
}

const drive = (driveId: string) => `${BASE}/drives/${encodeURIComponent(driveId)}`;

/**
 * A person's public keys.
 *
 * @throws ApiError 404 when they have not set up a vault key.
 */
export function fetchVaultPersonKeys(userId: string): Promise<VaultPersonKeysDto> {
	return apiJson<VaultPersonKeysDto>(`${BASE}/people/${encodeURIComponent(userId)}/keys`, {
		credentials: 'same-origin'
	});
}

export function fetchVaultMembers(driveId: string): Promise<VaultMembersDto> {
	return apiJson<VaultMembersDto>(`${drive(driveId)}/members`, { credentials: 'same-origin' });
}

/** Adds a person, with the copy of the vault key made for them. */
export async function addVaultMember(driveId: string, member: AddVaultMemberDto): Promise<void> {
	await sendJson(`${drive(driveId)}/members`, 'POST', member);
}

export async function setVaultMemberRole(
	driveId: string,
	userId: string,
	role: string
): Promise<void> {
	await sendJson(`${drive(driveId)}/members/${encodeURIComponent(userId)}`, 'PATCH', { role });
}

/** Replaces the vault's key; with `remove`, takes that person out in the same step. */
export async function rotateVaultKey(driveId: string, rotation: RotateVaultKeyDto): Promise<void> {
	await sendJson(`${drive(driveId)}/key`, 'POST', rotation);
}

export function leaveVault(driveId: string): Promise<void> {
	return sendEmpty(`${drive(driveId)}/leave`, 'POST');
}

/** The caller's own copy of the key, wrapped again by the caller. */
export async function adoptVaultKey(driveId: string, copy: AdoptVaultKeyDto): Promise<void> {
	await sendJson(`${drive(driveId)}/own-key`, 'PUT', copy);
}

export function fetchVaultKeyPins(): Promise<VaultKeyPinDto[]> {
	return apiJson<VaultKeyPinDto[]>(`${BASE}/pins`, { credentials: 'same-origin' });
}

export async function putVaultKeyPin(subjectId: string, pin: PutVaultKeyPinDto): Promise<void> {
	await sendJson(`${BASE}/pins/${encodeURIComponent(subjectId)}`, 'PUT', pin);
}
