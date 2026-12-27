import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { goto, page } = vi.hoisted(() => ({
	goto: vi.fn(),
	page: { params: { fileId: 'f1' }, url: new URL('http://localhost/office/f1') }
}));
vi.mock('$app/state', () => ({ page }));
vi.mock('$app/navigation', () => ({ goto, beforeNavigate: vi.fn() }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/api/endpoints/files', () => ({ getFile: vi.fn() }));
vi.mock('$lib/api/endpoints/folders', () => ({ getFolder: vi.fn() }));
vi.mock('$lib/api/endpoints/wopi', () => ({
	fetchOfficeEditors: vi.fn(async () => ({ enabled: true, editors: [] })),
	openOfficeSession: vi.fn(async () => ({ access_token: 't', action: 'view', editor: 'oo' })),
	wopiHostPageUrl: (id: string) => `/wopi/edit/${id}`
}));

import { getFile } from '$lib/api/endpoints/files';
import { getFolder } from '$lib/api/endpoints/folders';
import { openOfficeSession } from '$lib/api/endpoints/wopi';
import OfficePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	page.url = new URL('http://localhost/office/f1');
	m(getFile).mockResolvedValue({ id: 'f1', name: 'plan.docx', folder_id: 'd1' });
	m(getFolder).mockResolvedValue({ id: 'd1', name: 'Plans' });
});

// The address an editor is given for the document. ONLYOFFICE sends the
// whole window here after it converted an old format.
it('opens the document in the mode and editor its address asks for', async () => {
	page.url = new URL('http://localhost/office/f1?action=view&editor=oo');
	render(OfficePage);
	await screen.findByTestId('wopi-editor-frame');
	expect(openOfficeSession).toHaveBeenCalledWith(
		'f1',
		expect.objectContaining({ action: 'view', editor: 'oo' })
	);
});

/** The editor lets go of the document: its frame arrives at a blank page. */
async function close() {
	const frame = await screen.findByTestId('wopi-editor-frame');
	await fireEvent.click(screen.getByTestId('wopi-editor-close-btn'));
	await fireEvent.load(frame);
}

it('goes to the folder of the document when it is closed', async () => {
	render(OfficePage);
	await close();
	await waitFor(() => expect(goto).toHaveBeenCalledWith('/files/d1'));
});

// Shared by itself: its folder is somebody else's.
it('goes to the reader’s own files when they may not open that folder', async () => {
	m(getFolder).mockRejectedValue(new Error('403'));
	render(OfficePage);
	await close();
	await waitFor(() => expect(goto).toHaveBeenCalledWith('/files'));
});

it('says so when there is no such document', async () => {
	m(getFile).mockRejectedValue(new Error('gone'));
	render(OfficePage);
	expect(await screen.findByText('gone')).toBeTruthy();
	expect(screen.queryByTestId('wopi-editor-dialog')).toBeNull();
});
