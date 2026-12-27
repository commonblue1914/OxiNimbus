import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { pageState } = vi.hoisted(() => ({
	pageState: {
		page: { url: new URL('http://localhost/secure-view/file/f1'), params: { id: 'f1' } }
	}
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/api/endpoints/secureView', () => ({
	describeSecureFile: vi.fn(),
	securePageUrl: (id: string, n: number) => `/api/secure-view/files/${id}/pages/${n}`
}));

import { ApiError } from '$lib/api/client';
import { describeSecureFile } from '$lib/api/endpoints/secureView';
import SecureFilePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function pdf(pageCount: number | null, extra: Record<string, unknown> = {}) {
	return {
		id: 'f1',
		name: 'board.pdf',
		mime_type: 'application/pdf',
		size: 1000,
		modified_at: 0,
		kind: 'pdf',
		page_count: pageCount,
		problem: null,
		...extra
	};
}

beforeEach(() => vi.clearAllMocks());

it('draws one picture per page, from the page door only', async () => {
	m(describeSecureFile).mockResolvedValue(pdf(3));
	const { container } = render(SecureFilePage);
	await screen.findByTestId('secure-view-page-3');

	const imgs = [...container.querySelectorAll('img')];
	expect(imgs.map((i) => i.getAttribute('src'))).toEqual([
		'/api/secure-view/files/f1/pages/1',
		'/api/secure-view/files/f1/pages/2',
		'/api/secure-view/files/f1/pages/3'
	]);
	// Pin: nothing on the page reaches the bytes. A download or "open
	// original" link would be refused by the server, and offering one says
	// the viewer holds a right they do not.
	expect(container.querySelector('a[download], a[href*="/content"]')).toBeNull();
	for (const img of imgs) expect(img.getAttribute('draggable')).toBe('false');
	expect(screen.getByTestId('secure-view-banner')).toBeTruthy();
});

it('offers a retry when a page fails to draw, and asks again', async () => {
	m(describeSecureFile).mockResolvedValue(pdf(1));
	const { container } = render(SecureFilePage);
	await screen.findByTestId('secure-view-page-1');

	await fireEvent.error(container.querySelector('img') as HTMLImageElement);
	await fireEvent.click(await screen.findByTestId('secure-view-retry-1'));

	await waitFor(() =>
		expect(container.querySelector('img')?.getAttribute('src')).toBe(
			'/api/secure-view/files/f1/pages/1?try=1'
		)
	);
});

it('explains a file it cannot show instead of drawing nothing', async () => {
	m(describeSecureFile).mockResolvedValue(
		pdf(null, { kind: null, mime_type: 'application/zip', name: 'a.zip' })
	);
	render(SecureFilePage);
	expect(await screen.findByText("This file can't be shown here")).toBeTruthy();
});

it("passes on the server's reason when a PDF can't be drawn", async () => {
	m(describeSecureFile).mockResolvedValue(pdf(null, { problem: 'The PDF is password-protected' }));
	render(SecureFilePage);
	expect(await screen.findByText('The PDF is password-protected')).toBeTruthy();
});

// Pin: 403 from this API means "the organization turned it off", 404 means
// "not there or not yours". The two read differently to the person.
it('tells a switched-off organization from a missing file', async () => {
	m(describeSecureFile).mockRejectedValueOnce(new ApiError(403, 'Forbidden', '/x'));
	const first = render(SecureFilePage);
	expect(await screen.findByText('Secure view is turned off')).toBeTruthy();
	first.unmount();

	m(describeSecureFile).mockRejectedValueOnce(new ApiError(404, 'Not Found', '/x'));
	render(SecureFilePage);
	expect(await screen.findByText('Not available')).toBeTruthy();
});

// Pin: an Office file reads like a PDF: pages from the page door, and no
// editor. Collabora draws a watermark of its own, but the browser it runs in
// can be told to leave it out, so a secure viewer never gets an editor.
it('shows an Office file as pages, without an editor', async () => {
	m(describeSecureFile).mockResolvedValue(pdf(2, { kind: 'office', name: 'plan.docx' }));
	const { container } = render(SecureFilePage);
	const second = await screen.findByTestId('secure-view-page-2');

	expect(second.querySelector('img')?.getAttribute('src')).toBe(
		'/api/secure-view/files/f1/pages/2'
	);
	expect(second.classList).toContain('secure-view__page--paper');
	expect(container.querySelector('iframe')).toBeNull();
});

it('asks again when the server was too busy to make the pages', async () => {
	m(describeSecureFile).mockRejectedValueOnce(new ApiError(503, 'Service Unavailable', '/x'));
	render(SecureFilePage);
	expect(await screen.findByText('The server is busy')).toBeTruthy();

	m(describeSecureFile).mockResolvedValue(pdf(1, { kind: 'office', name: 'plan.docx' }));
	await fireEvent.click(screen.getByTestId('secure-view-reload'));
	expect(await screen.findByTestId('secure-view-page-1')).toBeTruthy();
});
