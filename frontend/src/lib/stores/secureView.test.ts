import { it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/endpoints/secureView', () => ({ fetchSecureViewStatus: vi.fn() }));

import { fetchSecureViewStatus } from '$lib/api/endpoints/secureView';
import { secureView } from './secureView.svelte';

const m = fetchSecureViewStatus as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	secureView.reset();
});

it('follows the server', async () => {
	m.mockResolvedValue(true);
	expect(await secureView.refresh()).toBe(true);
	expect(secureView.enabled).toBe(true);
});

// Pin: a failed lookup must read as OFF. Offering a role the server then
// refuses is a worse failure than offering one fewer.
it('reads a failed lookup as off', async () => {
	m.mockRejectedValue(new Error('network'));
	expect(await secureView.refresh()).toBe(false);
	expect(secureView.enabled).toBe(false);
});

it('asks once for overlapping callers', async () => {
	m.mockResolvedValue(true);
	await Promise.all([secureView.refresh(), secureView.refresh()]);
	expect(m).toHaveBeenCalledTimes(1);
});

// Pin: a lookup started for the previous user must not land after logout.
it('drops a lookup that started before a reset', async () => {
	let finish: (v: boolean) => void = () => {};
	m.mockReturnValue(new Promise<boolean>((r) => (finish = r)));
	const pending = secureView.refresh();
	secureView.reset();
	finish(true);
	await pending;
	expect(secureView.enabled).toBe(false);
});
