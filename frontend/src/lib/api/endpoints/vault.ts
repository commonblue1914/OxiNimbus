/**
 * Vault keys (`/api/vault`): where the browser keeps the wrapped copies of
 * a person's vault key set.
 *
 * Nothing that goes through here can open a vault. The passphrase and the
 * recovery phrase never leave the browser; the server holds bytes it
 * cannot read, and asks for the `verifier` (derived from the opened master
 * key) before it lets a wrapped copy be replaced.
 * Design: `docs/architecture/vault-keys.md`.
 */
import { ApiError, apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	CreateVaultKeysDto,
	ReplaceVaultKeyWrapDto,
	VaultKeyWrapInputDto,
	VaultKeysDto,
	VaultStatusDto
} from '$lib/api/generated/openapi/types.gen';

export type { CreateVaultKeysDto, VaultKeyWrapInputDto, VaultKeysDto, VaultStatusDto };

const BASE = '/api/vault';

async function send(url: string, method: string, body: unknown): Promise<Response> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return res;
}

/** Whether the server has vault keys on, and whether the caller has a key set. */
export function fetchVaultStatus(): Promise<VaultStatusDto> {
	return apiJson<VaultStatusDto>(`${BASE}/status`, { credentials: 'same-origin' });
}

/**
 * The caller's own key set, or `null` when there is none yet.
 *
 * 404 is the server's answer both for "no key set" and for "vault keys
 * are off here"; `fetchVaultStatus` tells the two apart.
 */
export async function fetchVaultKeys(): Promise<VaultKeysDto | null> {
	try {
		return await apiJson<VaultKeysDto>(`${BASE}/keys`, { credentials: 'same-origin' });
	} catch (e) {
		if (e instanceof ApiError && e.status === 404) return null;
		throw e;
	}
}

/**
 * Store a first key set.
 *
 * @throws ApiError 409 when the account already has one (made in another
 *   tab or on another device). Nothing is replaced.
 */
export async function createVaultKeys(keys: CreateVaultKeysDto): Promise<VaultKeysDto> {
	return (await send(`${BASE}/keys`, 'POST', keys)).json();
}

/**
 * Replace the copy of the master key that one secret opens.
 *
 * @throws ApiError 403 when `verifier` is not the one this key set was
 *   made with: the browser does not hold the master key.
 */
export async function replaceVaultKeyWrap(
	method: 'passphrase' | 'recovery',
	change: ReplaceVaultKeyWrapDto
): Promise<void> {
	await send(`${BASE}/keys/wraps/${method}`, 'PUT', change);
}
