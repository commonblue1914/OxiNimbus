import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { goto, pageState } = vi.hoisted(() => ({
	goto: vi.fn(),
	pageState: { page: { url: new URL('http://localhost/shared-with-me'), params: {} } }
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/api/endpoints/grants', () => ({ fetchSharedWithMe: vi.fn() }));
vi.mock('$lib/utils/ownerName', () => ({ resolveOwnerName: vi.fn(async () => 'Owen') }));
vi.mock('$lib/utils/folderAccess', () => ({
	folderAccessCached: () => false,
	probeFolderAccess: vi.fn(async () => false)
}));
vi.mock('$lib/api/endpoints/users', () => ({
	resolveUser: vi.fn(async (id: string) => ({
		id,
		name: 'Owen',
		email: 'owen@example.test',
		image: null,
		isExternal: false,
		isOnline: false
	}))
}));

import { fetchSharedWithMe } from '$lib/api/endpoints/grants';
import SharedWithMePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function file(id: string, name: string) {
	return {
		is_favorite: false,
		is_shared: false,
		category: 'Document',
		created_at: 0,
		id,
		mime_type: 'application/pdf',
		modified_at: 0,
		name,
		created_by: 'owen',
		updated_by: 'owen',
		folder_id: 'root',
		path: `/${name}`,
		size: 4,
		sort_date: 0,
		etag: 'e',
		content_hash: 'h'
	};
}

function share(id: string, name: string, permissions: string[]) {
	return {
		resource_type: 'file',
		resource: file(id, name),
		granted_by: 'owen',
		granted_at: '2026-12-23T00:00:00Z',
		permissions
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	m(fetchSharedWithMe).mockResolvedValue({
		items: [share('sv1', 'board.pdf', ['view']), share('rd1', 'notes.pdf', ['read', 'view'])],
		next_cursor: null
	});
});

// Pin: a secure-view share (view without read) must open in the secure
// viewer. The inline viewer reads the bytes, which the server refuses a
// secure viewer, so the old path showed an error where the pages should be.
it('opens a view-only share in the secure viewer', async () => {
	render(SharedWithMePage);
	await waitFor(() => expect(screen.getByText('board.pdf')).toBeTruthy());

	await fireEvent.click(screen.getByText('board.pdf'));

	expect(goto).toHaveBeenCalledWith('/secure-view/file/sv1');
});

// Pin: a view-only share offers no Download. The server would refuse it,
// and offering it tells the person they hold a right they do not have.
// An ordinary share beside it still offers one.
it('offers no download for a view-only share', async () => {
	render(SharedWithMePage);
	await waitFor(() => expect(screen.getByText('board.pdf')).toBeTruthy());

	await fireEvent.click(screen.getByTestId('resource-list-more-sv1-btn'));
	expect(await screen.findByText('Open parent folder')).toBeTruthy();
	expect(screen.queryByText('Download')).toBeNull();
});

it('still offers a download for an ordinary share', async () => {
	render(SharedWithMePage);
	await waitFor(() => expect(screen.getByText('notes.pdf')).toBeTruthy());

	await fireEvent.click(screen.getByTestId('resource-list-more-rd1-btn'));
	expect(await screen.findByText('Download')).toBeTruthy();
});

// Pin: no thumbnail for a view-only share. The thumbnail door refuses it,
// and the list's fallback would then fetch the original to draw one.
it('asks for no thumbnail of a view-only share', async () => {
	const { container } = render(SharedWithMePage);
	await waitFor(() => expect(screen.getByText('board.pdf')).toBeTruthy());

	const srcs = [...container.querySelectorAll('img.file-thumb')].map((i) => i.getAttribute('src'));
	expect(srcs.some((s) => s?.includes('sv1'))).toBe(false);
	expect(srcs.some((s) => s?.includes('rd1'))).toBe(true);
});

it('marks a view-only share before it is opened', async () => {
	render(SharedWithMePage);
	await waitFor(() => expect(screen.getByText('board.pdf')).toBeTruthy());

	expect(screen.getByTestId('shared-with-me-view-only-sv1')).toBeTruthy();
	expect(screen.queryByTestId('shared-with-me-view-only-rd1')).toBeNull();
});
