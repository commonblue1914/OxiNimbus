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
	CreateVaultDriveDto,
	CreateVaultFolderDto,
	UpdateVaultItemDto,
	VaultDriveDto,
	VaultItemDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	CreateVaultDriveDto,
	CreateVaultFolderDto,
	UpdateVaultItemDto,
	VaultDriveDto,
	VaultItemDto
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
