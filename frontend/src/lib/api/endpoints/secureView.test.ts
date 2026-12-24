import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', () => ({
	apiFetch: vi.fn(),
	apiJson: vi.fn(),
	apiErrorFromResponse: vi.fn(async () => new Error('refused'))
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { apiFetch, apiJson } from '$lib/api/client';
import {
	describeSecureFile,
	fetchSecureViewStatus,
	listSecureFolder,
	securePageUrl,
	setSecureViewEnabled
} from './secureView';

const fetchMock = apiFetch as unknown as ReturnType<typeof vi.fn>;
const jsonMock = apiJson as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => vi.clearAllMocks());

describe('secure view wrappers', () => {
	it('asks the members status endpoint, and reads anything but true as off', async () => {
		jsonMock.mockResolvedValueOnce({ enabled: true });
		expect(await fetchSecureViewStatus()).toBe(true);
		expect(jsonMock).toHaveBeenCalledWith('/api/secure-view/status', expect.anything());
		jsonMock.mockResolvedValueOnce({});
		expect(await fetchSecureViewStatus()).toBe(false);
	});

	it('addresses files, folders and pages under /api/secure-view', async () => {
		jsonMock.mockResolvedValue({});
		await describeSecureFile('f1');
		await listSecureFolder('d1');
		expect(jsonMock.mock.calls.map((c) => c[0])).toEqual([
			'/api/secure-view/files/f1',
			'/api/secure-view/folders/d1'
		]);
		expect(securePageUrl('f1', 3)).toBe('/api/secure-view/files/f1/pages/3');
	});

	it('turns the switch with a CSRF-guarded PUT and a closed body', async () => {
		fetchMock.mockResolvedValue({ ok: true, json: async () => ({ enabled: true }) });
		expect(await setSecureViewEnabled(true)).toEqual({ enabled: true });
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/admin/tenant/secure-view');
		expect(init.method).toBe('PUT');
		expect(init.headers['X-CSRF-Token']).toBe('t');
		// The server refuses unknown fields (422): send exactly `enabled`.
		expect(JSON.parse(init.body)).toEqual({ enabled: true });
	});

	it('throws the server refusal', async () => {
		fetchMock.mockResolvedValue({ ok: false });
		await expect(setSecureViewEnabled(false)).rejects.toThrow('refused');
	});
});
