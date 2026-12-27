import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/stores/dialogs.svelte', () => ({ confirmDialog: vi.fn() }));
vi.mock('$lib/api/endpoints/partners', () => ({
	listPartnerShares: vi.fn(),
	acceptPartnerShare: vi.fn(),
	removePartnerShare: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import {
	acceptPartnerShare,
	listPartnerShares,
	removePartnerShare,
	type PartnerShareDto
} from '$lib/api/endpoints/partners';
import { confirmDialog } from '$lib/stores/dialogs.svelte';
import PartnerSharesPanel from './PartnerSharesPanel.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function share(id: string, over: Partial<PartnerShareDto> = {}): PartnerShareDto {
	return {
		id,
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

const pending = (id: string, over: Partial<PartnerShareDto> = {}) =>
	share(id, { state: 'pending', ...over });

/** A refusal as the server words it. */
function refusal(status: number, type: string, message: string) {
	return new ApiError(status, 'Refused', '/api/partner-shares', type, message);
}

/** The options the panel handed to the confirmation dialog. */
function asked() {
	return m(confirmDialog).mock.calls[0][0] as {
		title: string;
		message: string;
		confirmText: string;
		action: () => Promise<void>;
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	m(listPartnerShares).mockResolvedValue([share('s1')]);
});

describe('what the card shows', () => {
	// Pin: with nothing received, the page looks as it does without the
	// feature. An empty card titled "Shared by partner organizations" above
	// everybody's list would advertise a feature most people never use.
	it('draws nothing when nothing was shared', async () => {
		m(listPartnerShares).mockResolvedValue([]);
		const { container } = render(PartnerSharesPanel);
		await waitFor(() => expect(listPartnerShares).toHaveBeenCalledTimes(1));
		await Promise.resolve();
		expect(screen.queryByTestId('partner-shares-panel')).toBeNull();
		expect(container.textContent?.trim()).toBe('');
	});

	// Pin: a list that could not be read costs one quiet line. The page's
	// own list below is still good, so this must not become an error page,
	// a toast, or a card with a table in it.
	it('says so in one line when the list cannot be read', async () => {
		m(listPartnerShares).mockRejectedValue(refusal(503, 'TransientBackend', 'Try again.'));
		render(PartnerSharesPanel);
		const line = await screen.findByTestId('partner-shares-load-failed');
		expect(line.textContent).toContain('could not be loaded');
		expect(line.classList.contains('muted')).toBe(true);
		expect(screen.queryByTestId('partner-shares-table')).toBeNull();
	});

	it('names the item, who shared it and from where, and what may be done with it', async () => {
		m(listPartnerShares).mockResolvedValue([
			share('s1'),
			share('s2', {
				name: 'contract.pdf',
				is_folder: false,
				can_write: true,
				sender_name: 'Bo Tanaka',
				partner_name: 'Borealis Ltd'
			})
		]);
		render(PartnerSharesPanel);
		const folder = await screen.findByTestId('partner-share-s1');
		expect(folder.textContent).toContain('Q3 plans');
		expect(folder.textContent).toContain('Ada Lindqvist at Aurora GmbH');
		expect(folder.textContent).toContain('Can view');
		const file = screen.getByTestId('partner-share-s2');
		expect(file.textContent).toContain('contract.pdf');
		expect(file.textContent).toContain('Bo Tanaka at Borealis Ltd');
		expect(file.textContent).toContain('Can edit');
	});

	// Pin: every name in a row was written by another organization. It is
	// text and nothing else: a name that looks like markup must come out as
	// the characters it is, never as an element of this page.
	it('renders names from the partner as text only', async () => {
		const markup = '<img src=x onerror=alert(1)>';
		m(listPartnerShares).mockResolvedValue([
			share('s1', { name: markup, sender_name: '<b>Ada</b>', partner_name: '<i>Aurora</i>' })
		]);
		const { container } = render(PartnerSharesPanel);
		const row = await screen.findByTestId('partner-share-s1');
		expect(row.textContent).toContain(markup);
		expect(row.textContent).toContain('<b>Ada</b> at <i>Aurora</i>');
		expect(container.querySelector('img, b, i')).toBeNull();
	});
});

describe('a share that waits to be accepted', () => {
	// Pin: a share that was not accepted cannot be opened, and nothing is
	// read from the partner before the person says so. Offering Open here
	// would lead to a refusal.
	it('offers Accept and Decline, and not Open', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s1')]);
		render(PartnerSharesPanel);
		expect(await screen.findByTestId('partner-share-accept-s1')).toBeTruthy();
		expect(screen.getByTestId('partner-share-decline-s1')).toBeTruthy();
		expect(screen.queryByTestId('partner-share-open-s1')).toBeNull();
		expect(screen.queryByTestId('partner-share-remove-s1')).toBeNull();
		// Nothing is accepted by looking at the list.
		expect(acceptPartnerShare).not.toHaveBeenCalled();
	});

	it('can be opened once it is accepted', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s1')]);
		m(acceptPartnerShare).mockResolvedValue(share('s1'));
		render(PartnerSharesPanel);
		await fireEvent.click(await screen.findByTestId('partner-share-accept-s1'));
		expect(acceptPartnerShare).toHaveBeenCalledWith('s1');
		expect(await screen.findByTestId('partner-share-open-s1')).toBeTruthy();
		expect(screen.queryByTestId('partner-share-accept-s1')).toBeNull();
	});

	// Pin: accepting swaps the row's Accept and Decline for Open and
	// Remove, so the button that was pressed is gone. The keyboard has to
	// land on what took its place; left on nothing, the next Tab starts
	// from the top of the page and "Open" is the whole list away.
	it('puts the keyboard on Open once the share is accepted', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s0', { name: 'Budget' }), pending('s1')]);
		m(acceptPartnerShare).mockResolvedValue(share('s1'));
		render(PartnerSharesPanel);
		await fireEvent.click(await screen.findByTestId('partner-share-accept-s1'));
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByTestId('partner-share-open-s1'))
		);
		// The other share is still waiting, untouched.
		expect(screen.getByTestId('partner-share-accept-s0')).toBeTruthy();
	});

	// Pin: a refused accept is shown on the share it is about, in the
	// server's words, and the share stays as it was. Without this the row
	// would turn into an accepted one that every Open then refuses.
	it('shows a refused accept in the row and leaves the share waiting', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s1')]);
		m(acceptPartnerShare).mockRejectedValue(
			refusal(403, 'AccessDenied', 'Sharing with that organization is switched off at the moment.')
		);
		render(PartnerSharesPanel);
		await fireEvent.click(await screen.findByTestId('partner-share-accept-s1'));
		expect((await screen.findByTestId('partner-share-error-s1')).textContent).toContain(
			'Sharing with that organization is switched off at the moment.'
		);
		expect(screen.getByTestId('partner-share-accept-s1')).toBeTruthy();
		expect(screen.queryByTestId('partner-share-open-s1')).toBeNull();
	});

	// Pin: declining cannot be taken back from here (the sender would have
	// to share again), so one click must not do it. The dialog says what
	// happens, and only its own button removes the share.
	it('declines only after the person confirmed, and says what declining means', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s1'), pending('s2', { name: 'Budget' })]);
		m(removePartnerShare).mockResolvedValue(undefined);
		render(PartnerSharesPanel);
		await fireEvent.click(await screen.findByTestId('partner-share-decline-s1'));

		expect(removePartnerShare).not.toHaveBeenCalled();
		expect(screen.getByTestId('partner-share-s1')).toBeTruthy();
		const dialog = asked();
		expect(dialog.message).toContain('Q3 plans');
		expect(dialog.message).toContain('Ada Lindqvist is not told');
		expect(dialog.message).toContain('share it with you again');

		await dialog.action();
		expect(removePartnerShare).toHaveBeenCalledWith('s1');
		await waitFor(() => expect(screen.queryByTestId('partner-share-s1')).toBeNull());
		expect(screen.getByTestId('partner-share-s2')).toBeTruthy();
	});

	// Pin: a refused decline stays in the dialog that asked, in the
	// server's words, and the share stays in the list. The dialog shows
	// what its action throws, so the action must throw.
	it('keeps the share when declining is refused', async () => {
		m(listPartnerShares).mockResolvedValue([pending('s1')]);
		m(removePartnerShare).mockRejectedValue(
			refusal(503, 'TransientBackend', 'Aurora GmbH could not be reached. Try again in a moment.')
		);
		render(PartnerSharesPanel);
		await fireEvent.click(await screen.findByTestId('partner-share-decline-s1'));
		await expect(asked().action()).rejects.toThrow(
			'Aurora GmbH could not be reached. Try again in a moment.'
		);
		expect(screen.getByTestId('partner-share-s1')).toBeTruthy();
	});
});

describe('a share that was accepted', () => {
	it('opens in the page for the share', async () => {
		render(PartnerSharesPanel);
		const open = await screen.findByTestId('partner-share-open-s1');
		expect(open.getAttribute('href')).toBe('/partner-shares/s1');
	});

	// Pin: the id is the server's, but it still goes into the address
	// encoded. An id with a "/" or "?" in it must not open another page.
	it('encodes the id in the address', async () => {
		m(listPartnerShares).mockResolvedValue([share('a/b?c')]);
		render(PartnerSharesPanel);
		const open = await screen.findByTestId('partner-share-open-a/b?c');
		expect(open.getAttribute('href')).toBe('/partner-shares/a%2Fb%3Fc');
	});

	// Pin: Remove takes the share off the list for good, so the first
	// click only arms the button. A list that loses a row on a slip of the
	// finger cannot be put right without asking the sender to share again.
	it('removes only on the second click', async () => {
		m(removePartnerShare).mockResolvedValue(undefined);
		render(PartnerSharesPanel);
		const remove = await screen.findByTestId('partner-share-remove-s1');

		await fireEvent.click(remove);
		expect(removePartnerShare).not.toHaveBeenCalled();
		expect(remove.textContent).toContain('Remove from my list?');
		expect(screen.getByTestId('partner-share-s1')).toBeTruthy();

		await fireEvent.click(remove);
		expect(removePartnerShare).toHaveBeenCalledWith('s1');
		// The last share gone, the card goes with it.
		await waitFor(() => expect(screen.queryByTestId('partner-shares-panel')).toBeNull());
	});

	it('keeps the share, with the reason, when removing is refused', async () => {
		m(removePartnerShare).mockRejectedValue(
			refusal(503, 'TransientBackend', 'Aurora GmbH could not be reached. Try again in a moment.')
		);
		render(PartnerSharesPanel);
		const remove = await screen.findByTestId('partner-share-remove-s1');
		await fireEvent.click(remove);
		await fireEvent.click(remove);
		expect((await screen.findByTestId('partner-share-error-s1')).textContent).toContain(
			'Aurora GmbH could not be reached. Try again in a moment.'
		);
		expect(screen.getByTestId('partner-share-s1')).toBeTruthy();
		expect(screen.getByTestId('partner-share-open-s1')).toBeTruthy();
	});
});

describe('a share that cannot be used right now', () => {
	// Pin: while the administrator has the partner switched off, every
	// call for the share is refused. The row says why and offers no Open,
	// instead of a link that leads to an error.
	it('is paused, without Open, while the partner is not approved', async () => {
		m(listPartnerShares).mockResolvedValue([share('s1', { usable: false })]);
		render(PartnerSharesPanel);
		expect((await screen.findByTestId('partner-share-paused-s1')).textContent).toContain(
			'Paused: Aurora GmbH is not an approved partner right now.'
		);
		expect(screen.queryByTestId('partner-share-open-s1')).toBeNull();
		expect(screen.getByTestId('partner-share-remove-s1')).toBeTruthy();
	});

	// The pause wins over an older note about the partner's server: it is
	// the reason nothing works now.
	it('says paused even when the last try failed for another reason', async () => {
		m(listPartnerShares).mockResolvedValue([
			share('s1', { usable: false, last_error: 'unreachable' })
		]);
		render(PartnerSharesPanel);
		expect(await screen.findByTestId('partner-share-paused-s1')).toBeTruthy();
		expect(screen.queryByTestId('partner-share-no-answer-s1')).toBeNull();
		expect(screen.queryByTestId('partner-share-open-s1')).toBeNull();
	});

	// Pin: a share the partner refused last time keeps Open, and the row
	// does not claim more than the server knows. Seen in a browser against
	// a real server: the partner's administrator paused us, a member opened
	// a share and was refused, the server recorded `withdrawn` (a pause and
	// a withdrawal answer alike), the partner resumed, and the row went on
	// saying "No longer shared with you." with Remove as its only button,
	// while the share worked again. Only a read that works clears the mark,
	// and without Open nothing on the page makes one. Component layer: the
	// row decides which buttons it draws.
	it('keeps Open when the partner refused last time, and says it may have been withdrawn', async () => {
		m(listPartnerShares).mockResolvedValue([share('s1', { last_error: 'withdrawn' })]);
		render(PartnerSharesPanel);
		expect((await screen.findByTestId('partner-share-withdrawn-s1')).textContent).toContain(
			'Aurora GmbH refused access the last time this was opened. It may have been withdrawn.'
		);
		expect(screen.getByTestId('partner-share-open-s1')).toBeTruthy();
		expect(screen.getByTestId('partner-share-remove-s1')).toBeTruthy();
	});

	// Pin: a partner's server that did not answer last time may answer
	// now. Taking Open away would lock the person out of a share that works
	// again, with nothing on the page to bring it back.
	it.each(['unreachable', 'unreadable'])(
		'keeps Open when the partner did not answer last time (%s)',
		async (lastError) => {
			m(listPartnerShares).mockResolvedValue([share('s1', { last_error: lastError })]);
			render(PartnerSharesPanel);
			expect((await screen.findByTestId('partner-share-no-answer-s1')).textContent).toContain(
				"Aurora GmbH's server did not answer the last time this was opened. Try again later."
			);
			expect(screen.getByTestId('partner-share-open-s1')).toBeTruthy();
		}
	);
});

describe('telling the page what it shows', () => {
	// Pin: the page under this card has an empty state of its own ("Nothing
	// has been shared with you yet") and a title that must come before this
	// card's heading, and it can know neither without the count. Zero until
	// the list is read, then the number of rows, then every change to it: a
	// removed share must count down, or the page would go on saying
	// "nothing else" above an empty space.
	it('says none while loading, then the number of rows, then one fewer after a removal', async () => {
		m(listPartnerShares).mockResolvedValue([share('s1'), pending('s2')]);
		m(removePartnerShare).mockResolvedValue(undefined);
		const onreport = vi.fn();
		render(PartnerSharesPanel, { props: { onreport } });

		expect(onreport).toHaveBeenLastCalledWith({ rows: 0, failed: false });
		await screen.findByTestId('partner-share-s1');
		await waitFor(() => expect(onreport).toHaveBeenLastCalledWith({ rows: 2, failed: false }));

		const remove = screen.getByTestId('partner-share-remove-s1');
		await fireEvent.click(remove);
		await fireEvent.click(remove);
		await waitFor(() => expect(onreport).toHaveBeenLastCalledWith({ rows: 1, failed: false }));
	});

	// Pin: a list that could not be read is not a list with nothing in it.
	// The card used to report "no rows" for both, and the page under it then
	// said "Nothing has been shared with you yet." right below the card's own
	// "…could not be loaded right now": a claim about shares nobody had been
	// able to look at. The card now says that its list failed, so the page
	// can keep to what it knows. Still no rows: the page must not treat the
	// one line as "there are shares above" either.
	it('says that the list could not be read, and no rows', async () => {
		m(listPartnerShares).mockRejectedValue(refusal(503, 'TransientBackend', 'Try again.'));
		const onreport = vi.fn();
		render(PartnerSharesPanel, { props: { onreport } });
		await screen.findByTestId('partner-shares-load-failed');
		await waitFor(() => expect(onreport).toHaveBeenLastCalledWith({ rows: 0, failed: true }));
		expect(onreport.mock.calls.every(([report]) => report.rows === 0)).toBe(true);
	});

	// The other half: a list that was read, with nothing or with shares in
	// it, is never reported as failed.
	it.each([
		['nothing was shared', []],
		['shares were received', [share('s1')]]
	])('does not say the list failed when %s', async (_what, list) => {
		m(listPartnerShares).mockResolvedValue(list);
		const onreport = vi.fn();
		render(PartnerSharesPanel, { props: { onreport } });
		await waitFor(() => expect(listPartnerShares).toHaveBeenCalledTimes(1));
		await waitFor(() =>
			expect(onreport).toHaveBeenLastCalledWith({ rows: list.length, failed: false })
		);
		expect(onreport.mock.calls.every(([report]) => report.failed === false)).toBe(true);
	});
});
