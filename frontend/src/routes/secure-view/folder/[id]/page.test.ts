import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const { pageState } = vi.hoisted(() => ({
	pageState: {
		page: { url: new URL('http://localhost/secure-view/folder/d1'), params: { id: 'd1' } }
	}
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/api/endpoints/secureView', () => ({ listSecureFolder: vi.fn() }));

import { listSecureFolder } from '$lib/api/endpoints/secureView';
import SecureFolderPage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

beforeEach(() => vi.clearAllMocks());

it('links sub-folders and viewable files into the secure viewer', async () => {
	m(listSecureFolder).mockResolvedValue({
		id: 'd1',
		name: 'Board',
		folders: [{ id: 'd2', name: 'Minutes' }],
		files: [
			{
				id: 'f1',
				name: 'plan.pdf',
				mime_type: 'application/pdf',
				size: 10,
				modified_at: 0,
				kind: 'pdf'
			},
			{
				id: 'f2',
				name: 'data.zip',
				mime_type: 'application/zip',
				size: 10,
				modified_at: 0,
				kind: null
			}
		]
	});
	render(SecureFolderPage);

	const sub = await screen.findByTestId('secure-view-folder-d2');
	expect(sub.getAttribute('href')).toBe('/secure-view/folder/d2');
	expect(screen.getByTestId('secure-view-file-f1').getAttribute('href')).toBe(
		'/secure-view/file/f1'
	);
	// Listed, but not a link: secure view draws only PDFs and pictures.
	const zip = screen.getByTestId('secure-view-file-f2');
	expect(zip.tagName).not.toBe('A');
	expect(screen.getByText("Can't be shown")).toBeTruthy();
});

it('says so when the folder is empty', async () => {
	m(listSecureFolder).mockResolvedValue({ id: 'd1', name: 'Board', folders: [], files: [] });
	render(SecureFolderPage);
	expect(await screen.findByText('This folder is empty')).toBeTruthy();
});
