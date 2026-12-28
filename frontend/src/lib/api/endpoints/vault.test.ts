import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', async (original) => ({
	...(await original<typeof import('$lib/api/client')>()),
	apiFetch: vi.fn(),
	apiJson: vi.fn()
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { ApiError, apiFetch, apiJson } from '$lib/api/client';
import { fetchVaultKeys, replaceVaultKeyWrap } from './vault';

const fetchMock = vi.mocked(apiFetch);
const jsonMock = vi.mocked(apiJson);

beforeEach(() => vi.resetAllMocks());

describe('reading the key set', () => {
	// The page offers "set up" on null. If a 404 were thrown instead, a
	// person without keys would see an error where the first step belongs.
	it('reads 404 as no key set yet', async () => {
		jsonMock.mockRejectedValue(new ApiError(404, 'Not found', '/api/vault/keys'));
		expect(await fetchVaultKeys()).toBeNull();
	});

	// A server fault is not proof that there are no keys: offering "set up"
	// then would end in a 409, or worse, hide that keys exist.
	it('does not read a server fault as no key set', async () => {
		jsonMock.mockRejectedValue(new ApiError(500, 'boom', '/api/vault/keys'));
		await expect(fetchVaultKeys()).rejects.toMatchObject({ status: 500 });
	});
});

describe('replacing a wrapped copy', () => {
	const change = {
		verifier: 'dg==',
		unlocked_with: 'recovery',
		wrap: { kdf: { name: 'argon2id' }, salt: 'cw==', wrapped_master: 'dw==' }
	};

	it('names the secret in the address and sends the proof', async () => {
		fetchMock.mockResolvedValue(new Response(null, { status: 204 }));
		await replaceVaultKeyWrap('passphrase', change);
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/vault/keys/wraps/passphrase');
		expect(init?.method).toBe('PUT');
		expect(init?.headers).toMatchObject({ 'X-CSRF-Token': 't' });
		expect(JSON.parse(String(init?.body))).toEqual(change);
	});

	// The page words 403 as "this browser no longer holds your key".
	it('keeps the status of a refusal', async () => {
		fetchMock.mockResolvedValue(
			new Response(JSON.stringify({ error_type: 'Forbidden', message: 'no' }), { status: 403 })
		);
		await expect(replaceVaultKeyWrap('recovery', change)).rejects.toMatchObject({ status: 403 });
	});
});
