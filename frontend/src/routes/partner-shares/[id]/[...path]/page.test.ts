import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { pageState } = vi.hoisted(() => ({
	pageState: {
		page: {
			url: new URL('http://localhost/partner-shares/s1'),
			params: { id: 's1', path: '' } as Record<string, string>
		}
	}
}));
vi.mock('$app/state', () => pageState);
vi.mock('$lib/stores/dialogs.svelte', () => ({ confirmDialog: vi.fn(), promptDialog: vi.fn() }));
vi.mock('$lib/api/endpoints/partners', async (original) => {
	const real = await original<typeof import('$lib/api/endpoints/partners')>();
	return {
		// Pure: keep them, mock only the requests.
		sharePath: real.sharePath,
		partnerShareDownloadUrl: real.partnerShareDownloadUrl,
		browsePartnerShare: vi.fn(),
		acceptPartnerShare: vi.fn(),
		uploadToPartnerShare: vi.fn(),
		createPartnerShareFolder: vi.fn()
	};
});

import { ApiError } from '$lib/api/client';
import {
	acceptPartnerShare,
	browsePartnerShare,
	createPartnerShareFolder,
	uploadToPartnerShare,
	type PartnerShareDto,
	type PartnerShareItemDto,
	type PartnerShareListingDto
} from '$lib/api/endpoints/partners';
import { confirmDialog, promptDialog } from '$lib/stores/dialogs.svelte';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import PartnerSharePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

const NOTICE_EDIT =
	'These files are stored at Aurora GmbH. Uploads go straight there and are not kept or scanned here.';
const NOTICE_VIEW =
	'These files are stored at Aurora GmbH, not here. You can download them, but not change them.';
const NOTICE_FILE =
	'This file is stored at Aurora GmbH, not here. When you download it, it comes from there.';

function share(over: Partial<PartnerShareDto> = {}): PartnerShareDto {
	return {
		id: 's1',
		name: 'Q3 plans',
		is_folder: true,
		can_write: false,
		state: 'accepted',
		usable: true,
		last_error: null,
		sender_name: 'Ada Lindqvist',
		partner_id: 'p1',
		partner_name: 'Aurora GmbH',
		partner_host: 'aurora.example',
		created_at: '2026-12-20T09:00:00Z',
		expires_at: null,
		...over
	};
}

const folder = (name: string): PartnerShareItemDto => ({ name, is_folder: true });
const file = (name: string, size = 2048): PartnerShareItemDto => ({
	name,
	is_folder: false,
	size,
	modified_at: '2026-12-01T10:00:00Z',
	content_type: 'application/pdf'
});

/** A folder inside the share, as the server lists it. */
function listing(
	path: string,
	children: PartnerShareItemDto[],
	over: Partial<PartnerShareDto> = {}
): PartnerShareListingDto {
	return {
		share: share(over),
		path,
		item: folder(path.split('/').pop() ?? ''),
		children
	};
}

/** A refusal as the server words it. */
function refusal(status: number, type: string, message: string) {
	return new ApiError(status, 'Refused', '/api/partner-shares/s1/items', type, message);
}

function at(id: string, path = '') {
	pageState.page.params = { id, path };
}

function signedIn(isExternal: boolean) {
	session.me = { full: { user: { id: 'u1', is_external: isExternal } } } as never;
}

function deferred() {
	let resolve!: () => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<void>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function picked(name: string) {
	return new File(['x'], name, { type: 'text/plain' });
}

/** Pick files in the page's file box, as the browser's dialog would. */
async function pick(...files: File[]) {
	await fireEvent.change(await screen.findByTestId('partner-upload-input'), {
		target: { files }
	});
}

function uploadRow(i: number) {
	return screen.getByTestId(`partner-upload-${i}`).textContent ?? '';
}

function names(container: HTMLElement) {
	return [...container.querySelectorAll('[data-testid^="partner-item-"] .partner-browser__name')]
		.map((el) => el.textContent?.trim())
		.filter(Boolean);
}

beforeEach(() => {
	vi.clearAllMocks();
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
	signedIn(false);
	at('s1');
	m(browsePartnerShare).mockResolvedValue(listing('', [folder('Drafts'), file('plan.pdf')]));
});

describe('who gets the page', () => {
	// Pin: with the feature off the server answers 404 on every one of
	// these calls, and nothing of the feature may show. The address can
	// still be typed, so the page explains itself and asks the server
	// nothing.
	it('asks nothing and shows nothing of a share when the feature is off', async () => {
		serverConfig.features = { ...serverConfig.features, partner_sharing: false };
		render(PartnerSharePage);
		expect(
			await screen.findByText('Sharing with partner organizations is not available here')
		).toBeTruthy();
		expect(browsePartnerShare).not.toHaveBeenCalled();
		expect(screen.queryByTestId('partner-browser')).toBeNull();
		expect(screen.queryByTestId('partner-upload-btn')).toBeNull();
	});

	// Pin: a guest is refused (403) by the server on all of it. Same
	// answer as above, and no request that would only be refused.
	it('asks nothing for a guest', async () => {
		signedIn(true);
		render(PartnerSharePage);
		expect(
			await screen.findByText('Sharing with partner organizations is not available here')
		).toBeTruthy();
		expect(browsePartnerShare).not.toHaveBeenCalled();
		expect(screen.queryByTestId('partner-browser')).toBeNull();
	});
});

describe('the listing', () => {
	it('reads the folder the address names', async () => {
		at('s1', 'Q3 plans/Drafts');
		m(browsePartnerShare).mockResolvedValue(listing('Q3 plans/Drafts', [file('a.pdf')]));
		render(PartnerSharePage);
		await screen.findByTestId('partner-items-table');
		expect(browsePartnerShare).toHaveBeenCalledWith('s1', 'Q3 plans/Drafts');
	});

	it('lists folders first, then by name', async () => {
		m(browsePartnerShare).mockResolvedValue(
			listing('', [file('b.pdf'), folder('Zeta'), file('a.pdf'), folder('alpha')])
		);
		const { container } = render(PartnerSharePage);
		await screen.findByTestId('partner-items-table');
		expect(names(container)).toEqual(['alpha', 'Zeta', 'a.pdf', 'b.pdf']);
	});

	// Pin: a folder's name comes from the partner and goes into the
	// address one name at a time, each encoded. Joined raw, "#2?" would cut
	// the address short and the link would open the folder above instead.
	it('links a folder one level deeper, each name encoded by itself', async () => {
		at('s1', 'Q3 plans');
		m(browsePartnerShare).mockResolvedValue(
			listing('Q3 plans', [folder('Drafts #2?'), file('plan.pdf')])
		);
		render(PartnerSharePage);
		const link = await screen.findByTestId('partner-item-link-0');
		expect(link.textContent?.trim()).toBe('Drafts #2?');
		expect(link.getAttribute('href')).toBe('/partner-shares/s1/Q3%20plans/Drafts%20%232%3F');
	});

	// Pin: the line that says where the files are is on screen whenever a
	// listing is, whatever the share allows and however little is in it.
	// The ordinary file pages promise trash, versions and a virus scan;
	// none of that holds here, and the person has to be told before they
	// upload.
	//
	// And it is true for what is on screen. One text for every share said
	// "Uploads go straight there" above a share that can only be viewed,
	// and "These files" above a single one.
	const oneFile = (canWrite: boolean): PartnerShareListingDto => ({
		share: share({ name: 'contract.pdf', is_folder: false, can_write: canWrite }),
		path: '',
		item: { name: '', is_folder: false, size: 2048 },
		children: []
	});
	it.each([
		['a share that can only be viewed', listing('', [file('plan.pdf')]), NOTICE_VIEW],
		[
			'a share that can be changed',
			listing('', [file('plan.pdf')], { can_write: true }),
			NOTICE_EDIT
		],
		['an empty folder', listing('', []), NOTICE_VIEW],
		['a single file', oneFile(false), NOTICE_FILE],
		['a single file that may be changed', oneFile(true), NOTICE_FILE]
	])('always says where the files are stored (%s)', async (_what, dto, notice) => {
		m(browsePartnerShare).mockResolvedValue(dto);
		render(PartnerSharePage);
		expect((await screen.findByTestId('partner-share-notice')).textContent).toContain(notice);
	});

	// Pin: a folder has no size, and a partner need not say when an item was
	// changed. On a phone each cell carries its label, so an empty one read
	// "Size" and then nothing.
	it('shows a dash for a size or a date there is none of', async () => {
		m(browsePartnerShare).mockResolvedValue(listing('', [folder('Drafts')]));
		render(PartnerSharePage);
		const row = await screen.findByTestId('partner-item-0');
		expect(row.querySelector('[data-area="size"]')?.textContent?.trim()).toBe('—');
		expect(row.querySelector('[data-area="modified"]')?.textContent?.trim()).toBe('—');
	});

	it('says so when the folder is empty', async () => {
		m(browsePartnerShare).mockResolvedValue(listing('', []));
		render(PartnerSharePage);
		expect(await screen.findByText('This folder is empty.')).toBeTruthy();
		expect(screen.queryByTestId('partner-items-table')).toBeNull();
	});

	// Pin: a file from another organization is downloaded and nothing
	// else. The row carries one link, to the download address, with the
	// `download` attribute; the name is not a link, and the page draws no
	// picture, frame or player, whatever the partner says the file is.
	it('offers a file as a download only, never a preview', async () => {
		at('s1', 'Q3 plans');
		m(browsePartnerShare).mockResolvedValue(
			listing('Q3 plans', [
				{ name: 'photo #1.png', is_folder: false, size: 10, content_type: 'image/png' },
				{ name: 'page.html', is_folder: false, size: 10, content_type: 'text/html' }
			])
		);
		const { container } = render(PartnerSharePage);
		const row = await screen.findByTestId('partner-item-1');
		const links = [...row.querySelectorAll('a')];
		expect(links).toHaveLength(1);
		const download = screen.getByTestId('partner-item-download-1');
		expect(links[0]).toBe(download);
		expect(download.getAttribute('href')).toBe(
			'/api/partner-shares/s1/content?path=Q3%20plans%2Fphoto%20%231.png'
		);
		expect(download.getAttribute('download')).toBe('photo #1.png');
		expect(download.hasAttribute('target')).toBe(false);
		expect(container.querySelector('img, picture, iframe, embed, object, video, audio')).toBeNull();
	});

	// Pin: a share of one file lists that file. At the share's top the
	// partner gives the item no name, so the row and the saved file take
	// the share's name; without it the row is blank and the download is
	// saved as "content".
	it("shows a single shared file under the share's name, with its download", async () => {
		m(browsePartnerShare).mockResolvedValue({
			share: share({ name: 'contract.pdf', is_folder: false, can_write: true }),
			path: '',
			item: { name: '', is_folder: false, size: 2048 },
			children: []
		});
		const { container } = render(PartnerSharePage);
		const download = await screen.findByTestId('partner-item-download-0');
		expect(names(container)).toEqual(['contract.pdf']);
		expect(download.getAttribute('href')).toBe('/api/partner-shares/s1/content');
		expect(download.getAttribute('download')).toBe('contract.pdf');
		// A file is not a place to put things, whatever the share allows.
		expect(screen.queryByTestId('partner-upload-btn')).toBeNull();
		expect(screen.queryByTestId('partner-new-folder-btn')).toBeNull();
	});

	it('shows the way back up: the list, the share, then each folder', async () => {
		at('s1', 'Q3 plans/Drafts #2?');
		m(browsePartnerShare).mockResolvedValue(
			listing('Q3 plans/Drafts #2?', [], { name: 'Aurora handover' })
		);
		render(PartnerSharePage);
		const top = await screen.findByTestId('partner-breadcrumb-top');
		expect(screen.getByTestId('partner-breadcrumb-home').getAttribute('href')).toBe(
			'/shared-with-me'
		);
		expect(top.textContent?.trim()).toBe('Aurora handover');
		expect(top.getAttribute('href')).toBe('/partner-shares/s1');
		expect(screen.getByTestId('partner-breadcrumb-0').getAttribute('href')).toBe(
			'/partner-shares/s1/Q3%20plans'
		);
		const leaf = screen.getByTestId('partner-breadcrumb-1');
		expect(leaf.getAttribute('href')).toBe('/partner-shares/s1/Q3%20plans/Drafts%20%232%3F');
		expect(leaf.getAttribute('aria-current')).toBe('page');
	});

	// Pin: every name on this page was written by another organization. A
	// name that looks like markup comes out as its characters, never as an
	// element of this page.
	it('renders names from the partner as text only', async () => {
		const markup = '<img src=x onerror=alert(1)>';
		m(browsePartnerShare).mockResolvedValue(
			listing('', [folder(markup)], { name: '<b>Plans</b>', partner_name: '<i>Aurora</i>' })
		);
		const { container } = render(PartnerSharePage);
		const link = await screen.findByTestId('partner-item-link-0');
		expect(link.textContent?.trim()).toBe(markup);
		expect(screen.getByTestId('partner-breadcrumb-top').textContent?.trim()).toBe('<b>Plans</b>');
		expect(screen.getByTestId('partner-share-notice').textContent).toContain('<i>Aurora</i>');
		expect(container.querySelector('img, b, i')).toBeNull();
	});
});

describe('what the server refuses', () => {
	// Pin: 403 is the partner taking the share back, or sharing with it
	// being switched off. The page says so in the server's words and
	// offers the one thing left to do. "Try again" would only repeat the
	// refusal.
	it('shows a refusal in place, with the way back to the list', async () => {
		m(browsePartnerShare).mockRejectedValue(
			refusal(
				403,
				'AccessDenied',
				'Aurora GmbH no longer gives access to this share. It may have been withdrawn.'
			)
		);
		render(PartnerSharePage);
		expect(
			await screen.findByText(
				'Aurora GmbH no longer gives access to this share. It may have been withdrawn.'
			)
		).toBeTruthy();
		expect(screen.getByTestId('partner-back-link').getAttribute('href')).toBe('/shared-with-me');
		expect(screen.queryByTestId('partner-retry-btn')).toBeNull();
		expect(screen.queryByTestId('partner-items-table')).toBeNull();
	});

	// Pin: the page keeps the share's name when the partner takes the share
	// back while it is open. The title came from the listing alone, so the
	// refusal stood under "Shared by a partner organization" and did not say
	// which share it was about (and the title flickered on every folder).
	it('says which share was taken back while it was open', async () => {
		m(browsePartnerShare)
			.mockResolvedValueOnce(listing('', [file('plan.pdf')], { can_write: true }))
			.mockRejectedValue(
				refusal(
					403,
					'AccessDenied',
					'Aurora GmbH no longer gives access to this share. It may have been withdrawn.'
				)
			);
		m(uploadToPartnerShare).mockResolvedValue(undefined);
		render(PartnerSharePage);
		await screen.findByTestId('partner-items-table');
		await pick(picked('a.txt'));
		await screen.findByTestId('partner-back-link');
		expect(screen.getByRole('heading', { name: 'Q3 plans' })).toBeTruthy();
	});

	// Pin: a folder that is gone does not mean the share is. Below the top
	// the way forward is the share's top; sending the person back to the
	// list would hide everything else that is still shared. The server's
	// text for "not found" names a record, not a reason, so the page says
	// it in the app's own sentence instead of printing that.
	it("leads to the share's top when a folder inside it is gone", async () => {
		at('s1', 'Q3 plans/Old');
		m(browsePartnerShare).mockRejectedValue(
			refusal(404, 'NotFound', 'PartnerShare not found: that item')
		);
		render(PartnerSharePage);
		expect(await screen.findByText('That item no longer exists.')).toBeTruthy();
		expect(screen.queryByText(/PartnerShare/)).toBeNull();
		expect(screen.getByTestId('partner-top-link').getAttribute('href')).toBe('/partner-shares/s1');
		expect(screen.queryByTestId('partner-back-link')).toBeNull();
	});

	// At the top there is nothing above to go to but the list.
	it('leads back to the list when the share itself is not found', async () => {
		m(browsePartnerShare).mockRejectedValue(
			refusal(404, 'NotFound', 'PartnerShare not found: 6f1c0d2e-0000-4000-8000-000000000001')
		);
		render(PartnerSharePage);
		expect(await screen.findByText('That item no longer exists.')).toBeTruthy();
		expect(screen.queryByText(/6f1c0d2e/)).toBeNull();
		expect(screen.getByTestId('partner-back-link').getAttribute('href')).toBe('/shared-with-me');
		expect(screen.queryByTestId('partner-top-link')).toBeNull();
	});

	// Pin: a share opened before it was accepted (from an old link, or the
	// bell) offers Accept right here. The server answers 412 for that
	// (`tests/multitenant/83_partner_sharing.hurl`), and the page must not
	// show the general wording for that answer, which is about a file that
	// somebody else changed. Nothing is accepted without the click.
	it('offers to accept a share that was not accepted yet (412)', async () => {
		m(browsePartnerShare)
			.mockRejectedValueOnce(refusal(412, 'PreconditionFailed', 'Accept the share first.'))
			.mockResolvedValue(listing('', [file('plan.pdf')]));
		m(acceptPartnerShare).mockResolvedValue(share());
		render(PartnerSharePage);

		expect(await screen.findByText('Accept the share first.')).toBeTruthy();
		expect(acceptPartnerShare).not.toHaveBeenCalled();
		expect(browsePartnerShare).toHaveBeenCalledTimes(1);

		await fireEvent.click(screen.getByTestId('partner-accept-btn'));
		expect(acceptPartnerShare).toHaveBeenCalledWith('s1');
		expect(await screen.findByTestId('partner-items-table')).toBeTruthy();
		expect(browsePartnerShare).toHaveBeenCalledTimes(2);
	});

	// Pin: 409 is not "accept it first". The page once read it as that too,
	// because the server's documentation said 409 where the server says
	// 412. A real 409 is about a share that is already accepted (the item
	// is in use at the partner), so offering Accept there would be a button
	// that cannot help, under a sentence about something else. It is shown
	// as the refusal it is, in the server's words, and may pass: try again.
	it('does not offer Accept for a 409, which is a refusal of its own', async () => {
		m(browsePartnerShare)
			.mockRejectedValueOnce(
				refusal(409, 'Conflict', 'That item is in use at Aurora GmbH. Try again in a moment.')
			)
			.mockResolvedValue(listing('', [file('plan.pdf')]));
		render(PartnerSharePage);

		expect(
			await screen.findByText('That item is in use at Aurora GmbH. Try again in a moment.')
		).toBeTruthy();
		expect(screen.queryByTestId('partner-accept-btn')).toBeNull();
		expect(screen.queryByText(/Accept it to open it/)).toBeNull();

		await fireEvent.click(screen.getByTestId('partner-retry-btn'));
		expect(await screen.findByTestId('partner-items-table')).toBeTruthy();
		expect(acceptPartnerShare).not.toHaveBeenCalled();
	});

	// Pin: a refused accept is shown where it was asked, and the page
	// still offers it. Reading the share again would only be refused again.
	it('shows a refused accept and keeps offering it', async () => {
		m(browsePartnerShare).mockRejectedValue(
			refusal(412, 'PreconditionFailed', 'Accept the share first.')
		);
		m(acceptPartnerShare).mockRejectedValue(
			refusal(403, 'AccessDenied', 'Sharing with that organization is switched off at the moment.')
		);
		render(PartnerSharePage);
		await fireEvent.click(await screen.findByTestId('partner-accept-btn'));
		expect((await screen.findByTestId('partner-accept-error')).textContent).toContain(
			'Sharing with that organization is switched off at the moment.'
		);
		expect(screen.getByTestId('partner-accept-btn')).toBeTruthy();
		expect(browsePartnerShare).toHaveBeenCalledTimes(1);
	});

	// Pin: a partner's server that did not answer is worth another try,
	// from the same folder. The page keeps its place and reads again on the
	// click, not by itself.
	it('offers to try again when the partner did not answer', async () => {
		at('s1', 'Q3 plans');
		m(browsePartnerShare)
			.mockRejectedValueOnce(
				refusal(503, 'TransientBackend', 'Aurora GmbH could not be reached. Try again in a moment.')
			)
			.mockResolvedValue(listing('Q3 plans', [file('plan.pdf')]));
		render(PartnerSharePage);

		expect(
			await screen.findByText('Aurora GmbH could not be reached. Try again in a moment.')
		).toBeTruthy();
		expect(browsePartnerShare).toHaveBeenCalledTimes(1);

		await fireEvent.click(screen.getByTestId('partner-retry-btn'));
		expect(await screen.findByTestId('partner-items-table')).toBeTruthy();
		expect(browsePartnerShare).toHaveBeenLastCalledWith('s1', 'Q3 plans');
	});
});

describe('changing what is there', () => {
	// Pin: a share that can only be viewed offers no way to change it. The
	// partner's server would refuse the upload after the whole file was
	// sent.
	it('offers neither Upload nor New folder on a share that can only be viewed', async () => {
		render(PartnerSharePage);
		await screen.findByTestId('partner-items-table');
		expect(screen.queryByTestId('partner-upload-btn')).toBeNull();
		expect(screen.queryByTestId('partner-new-folder-btn')).toBeNull();
		expect(screen.queryByTestId('partner-upload-input')).toBeNull();
	});

	describe('uploading', () => {
		beforeEach(() => {
			at('s1', 'Q3 plans');
			m(browsePartnerShare).mockResolvedValue(
				listing('Q3 plans', [folder('Drafts'), file('plan.pdf')], { can_write: true })
			);
		});

		// Pin: files go one after another, into the folder that was on
		// screen, and the listing is read again after each. Sent all at
		// once, a refusal for the first would arrive after the others were
		// already on their way to the partner.
		it('sends the files one after another and reads the folder again', async () => {
			const first = deferred();
			m(uploadToPartnerShare).mockReturnValueOnce(first.promise).mockResolvedValue(undefined);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			const a = picked('a.txt');
			const b = picked('b #2.txt');
			await pick(a, b);

			await waitFor(() => expect(uploadToPartnerShare).toHaveBeenCalledTimes(1));
			expect(uploadToPartnerShare).toHaveBeenCalledWith('s1', 'Q3 plans/a.txt', a);
			expect(uploadRow(0)).toContain('Uploading…');
			expect(uploadRow(1)).toContain('Waiting');
			expect(browsePartnerShare).toHaveBeenCalledTimes(1);

			first.resolve();
			await waitFor(() => expect(uploadToPartnerShare).toHaveBeenCalledTimes(2));
			expect(uploadToPartnerShare).toHaveBeenLastCalledWith('s1', 'Q3 plans/b #2.txt', b);
			await waitFor(() => expect(uploadRow(1)).toContain('Uploaded'));
			expect(uploadRow(0)).toContain('Uploaded');
			// Once on arrival, once after each file.
			expect(browsePartnerShare).toHaveBeenCalledTimes(3);
			expect(browsePartnerShare).toHaveBeenLastCalledWith('s1', 'Q3 plans');
		});

		// Pin: an upload replaces a file of the same name at the partner,
		// and nothing here can bring the old one back (no trash, no
		// versions). The person is asked first, told where it happens, and
		// "no" leaves the file alone.
		it('asks before replacing a file that is already there, and keeps it on "no"', async () => {
			m(confirmDialog).mockResolvedValue(false);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			await pick(picked('plan.pdf'));

			await waitFor(() => expect(confirmDialog).toHaveBeenCalledTimes(1));
			const dialog = m(confirmDialog).mock.calls[0][0] as { message: string };
			expect(dialog.message).toContain('"plan.pdf" is already in this folder at Aurora GmbH');
			expect(dialog.message).toContain('replaces it');
			await waitFor(() => expect(uploadRow(0)).toContain('the file that is there was kept'));
			expect(uploadToPartnerShare).not.toHaveBeenCalled();
		});

		it('replaces the file once the person agreed', async () => {
			m(confirmDialog).mockResolvedValue(true);
			m(uploadToPartnerShare).mockResolvedValue(undefined);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			const replacement = picked('plan.pdf');
			await pick(replacement);

			await waitFor(() =>
				expect(uploadToPartnerShare).toHaveBeenCalledWith('s1', 'Q3 plans/plan.pdf', replacement)
			);
			await waitFor(() => expect(uploadRow(0)).toContain('Uploaded'));
		});

		// A new name is nobody's file to lose: no question is asked.
		it('does not ask about a name that is not taken', async () => {
			m(uploadToPartnerShare).mockResolvedValue(undefined);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			await pick(picked('new.txt'));
			await waitFor(() => expect(uploadRow(0)).toContain('Uploaded'));
			expect(confirmDialog).not.toHaveBeenCalled();
		});

		// Pin: a file is never written over a folder of the same name. What
		// the partner's server would do with that is not ours to find out.
		it('does not upload over a folder of the same name', async () => {
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			await pick(picked('Drafts'));
			await waitFor(() =>
				expect(uploadRow(0)).toContain('a folder with this name is already here')
			);
			expect(uploadToPartnerShare).not.toHaveBeenCalled();
			expect(confirmDialog).not.toHaveBeenCalled();
		});

		// Pin: one file that fails says why on its own line, and the files
		// after it still go. A single toast for the lot would not say which
		// file has to be picked again.
		it('says why a file failed on its own line, and goes on with the rest', async () => {
			m(uploadToPartnerShare)
				.mockRejectedValueOnce(
					refusal(
						503,
						'TransientBackend',
						'Aurora GmbH could not be reached. Try again in a moment.'
					)
				)
				.mockResolvedValue(undefined);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			await pick(picked('a.txt'), picked('b.txt'));

			await waitFor(() => expect(uploadRow(1)).toContain('Uploaded'));
			expect(uploadRow(0)).toContain('Aurora GmbH could not be reached. Try again in a moment.');
			expect(uploadToPartnerShare).toHaveBeenCalledTimes(2);
		});

		// Pin: 403 on an upload means the share is view-only now or was
		// taken back, so the files after it are not sent at all. Each file's
		// line says so in the server's words. The page says it once: the same
		// sentence stood again under the notice, a few lines below the list.
		// Closing the list leaves it there, with the way back.
		it('stops after a refusal that will not pass, and says so', async () => {
			m(uploadToPartnerShare).mockRejectedValue(
				refusal(403, 'AccessDenied', 'This share can only be viewed.')
			);
			render(PartnerSharePage);
			await screen.findByTestId('partner-upload-btn');
			await pick(picked('a.txt'), picked('b.txt'));

			await waitFor(() => expect(uploadRow(1)).toContain('This share can only be viewed.'));
			expect(uploadRow(0)).toContain('This share can only be viewed.');
			expect(uploadToPartnerShare).toHaveBeenCalledTimes(1);
			expect(screen.queryByTestId('partner-write-refused')).toBeNull();

			await fireEvent.click(await screen.findByTestId('partner-uploads-close-btn'));
			const refused = await screen.findByTestId('partner-write-refused');
			expect(refused.textContent).toContain('This share can only be viewed.');
			expect(refused.querySelector('a')?.getAttribute('href')).toBe('/shared-with-me');
		});
	});

	describe('a new folder', () => {
		/** What the page handed to the name dialog. */
		function nameDialog() {
			return m(promptDialog).mock.calls[0][0] as {
				message: string;
				action: (typed: string) => Promise<void>;
			};
		}

		beforeEach(() => {
			at('s1', 'Q3 plans');
			m(browsePartnerShare).mockResolvedValue(
				listing('Q3 plans', [file('plan.pdf')], { can_write: true })
			);
		});

		// Pin: these are refused before anything is sent. A "/" or "\"
		// would create the folder somewhere other than the folder on
		// screen, and "." and ".." name the folder itself and the one above.
		it.each(['', '   ', '.', '..', 'a/b', 'a\\b'])(
			'refuses the name %j without asking the server',
			async (typed) => {
				render(PartnerSharePage);
				await fireEvent.click(await screen.findByTestId('partner-new-folder-btn'));
				await expect(nameDialog().action(typed)).rejects.toThrow();
				expect(createPartnerShareFolder).not.toHaveBeenCalled();
			}
		);

		it('creates it in the folder on screen, then reads the folder again', async () => {
			m(createPartnerShareFolder).mockResolvedValue(undefined);
			render(PartnerSharePage);
			await fireEvent.click(await screen.findByTestId('partner-new-folder-btn'));
			// Nothing is created by opening the dialog.
			expect(createPartnerShareFolder).not.toHaveBeenCalled();
			expect(nameDialog().message).toContain('The folder is created at Aurora GmbH.');

			await nameDialog().action('  Drafts  ');
			expect(createPartnerShareFolder).toHaveBeenCalledWith('s1', 'Q3 plans/Drafts');
			expect(browsePartnerShare).toHaveBeenCalledTimes(2);
			expect(browsePartnerShare).toHaveBeenLastCalledWith('s1', 'Q3 plans');
		});

		// Pin: a refused folder stays in the dialog that asked, with what
		// was typed, in the server's words. The dialog shows what its
		// action throws, so the action must throw that sentence.
		it("hands the server's refusal to the dialog that asked", async () => {
			m(createPartnerShareFolder).mockRejectedValue(
				refusal(409, 'AlreadyExists', 'A folder named "Drafts" is already there.')
			);
			render(PartnerSharePage);
			await fireEvent.click(await screen.findByTestId('partner-new-folder-btn'));
			await expect(nameDialog().action('Drafts')).rejects.toThrow(
				'A folder named "Drafts" is already there.'
			);
			expect(browsePartnerShare).toHaveBeenCalledTimes(1);
		});
	});
});

describe('the keyboard, when the button that was pressed is taken away', () => {
	// Pin: "Accept" is gone once the share opens, and "Close" goes with
	// the list of uploads. A button that is removed while it holds the
	// focus drops the focus to the top of the document, so a person on a
	// keyboard or a screen reader would be sent back to the start of the
	// page. The page keeps the focus on itself instead.
	it('stays on the page once the share is accepted', async () => {
		m(browsePartnerShare)
			.mockRejectedValueOnce(refusal(412, 'PreconditionFailed', 'Accept the share first.'))
			.mockResolvedValue(listing('', [file('plan.pdf')]));
		m(acceptPartnerShare).mockResolvedValue(share());
		render(PartnerSharePage);

		const accept = await screen.findByTestId('partner-accept-btn');
		accept.focus();
		await fireEvent.click(accept);
		await screen.findByTestId('partner-items-table');
		await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('partner-browser')));
	});

	it('stays on the page once the list of uploads is closed', async () => {
		m(browsePartnerShare).mockResolvedValue(listing('', [file('plan.pdf')], { can_write: true }));
		m(uploadToPartnerShare).mockResolvedValue(undefined);
		render(PartnerSharePage);
		await screen.findByTestId('partner-upload-btn');
		await pick(picked('a.txt'));

		const close = await screen.findByTestId('partner-uploads-close-btn');
		close.focus();
		await fireEvent.click(close);
		await waitFor(() => expect(screen.queryByTestId('partner-uploads')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(screen.getByTestId('partner-browser')));
	});
});
