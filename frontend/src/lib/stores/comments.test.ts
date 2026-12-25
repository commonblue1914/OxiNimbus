import { it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/endpoints/comments', () => ({ fetchCommentsStatus: vi.fn() }));

import { fetchCommentsStatus } from '$lib/api/endpoints/comments';
import { commentsFeature } from './comments.svelte';

const m = fetchCommentsStatus as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	commentsFeature.reset();
});

it('follows the server', async () => {
	m.mockResolvedValue(true);
	expect(await commentsFeature.refresh()).toBe(true);
	expect(commentsFeature.enabled).toBe(true);
});

// Pin: comments have their own switch, not secure view's. The store must
// ask the comments status and nothing else, or turning secure view on
// would show comments to an organization that turned them off.
it('asks the comments switch', async () => {
	m.mockResolvedValue(false);
	expect(await commentsFeature.refresh()).toBe(false);
	expect(m).toHaveBeenCalledTimes(1);
});

// Pin: a failed lookup reads as OFF (no Comments button the server would
// then refuse).
it('reads a failed lookup as off', async () => {
	m.mockRejectedValue(new Error('network'));
	expect(await commentsFeature.refresh()).toBe(false);
	expect(commentsFeature.enabled).toBe(false);
});
