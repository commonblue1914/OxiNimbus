import { expect, it, vi } from 'vitest';

vi.mock('$lib/api/client', () => ({
	apiJson: vi.fn(),
	apiFetch: vi.fn(),
	apiErrorFromResponse: vi.fn()
}));

import { apiJson } from '$lib/api/client';
import { listDrives } from './drives';

// A vault is a drive on the server, so `GET /api/drives` returns it, named
// by its id. Shown in the drive picker it was an entry nobody could read
// and every click on it failed with "this item is in an encrypted vault".
// The wrapper is the one place every drive list in the app passes through.
it('leaves vaults out of the drive list', async () => {
	const drive = (id: string, protection: string) => ({ id, kind: 'shared', name: id, protection });
	vi.mocked(apiJson).mockResolvedValue([
		drive('home', 'plain'),
		drive('8d1c4d0e-9c69-4d6f-8a1d-2e116f1d1a52', 'client_encrypted'),
		drive('team', 'plain')
	]);
	expect((await listDrives()).map((d) => d.id)).toEqual(['home', 'team']);
	expect(apiJson).toHaveBeenCalledWith('/api/drives', { credentials: 'same-origin' });
});
