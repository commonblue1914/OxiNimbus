/**
 * The partner list by itself, for what only shows with two rows at work.
 * Everything else about the list (states, dialogs, what each action sends)
 * is pinned through the card that owns it, in
 * `../PartnerOrganizationsCard.test.ts`.
 */
import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/partners', () => ({
	updatePartner: vi.fn(),
	suspendPartner: vi.fn(),
	checkPartner: vi.fn(),
	removePartner: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import { checkPartner, removePartner, type PartnerDto } from '$lib/api/endpoints/partners';
import PartnerTable from './PartnerTable.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function partner(id: string, over: Partial<PartnerDto> = {}): PartnerDto {
	return {
		id,
		display_name: 'Aurora GmbH',
		host: 'aurora.example',
		status: 'active',
		usable: true,
		software: 'OxiNimbus',
		api_version: '1.2.0',
		supports_invites: true,
		contact_count: 3,
		sent_count: 5,
		received_count: 2,
		created_at: '2026-11-01T09:00:00Z',
		checked_at: '2026-12-20T09:00:00Z',
		last_ok_at: '2026-12-20T09:00:00Z',
		last_error: null,
		expires_at: null,
		...over
	};
}

const aurora = partner('p1');
const borealis = partner('p2', { display_name: 'Borealis Ltd', host: 'borealis.example' });

/** A check the test answers when it chooses to. */
function pendingCheck() {
	let answer!: (p: PartnerDto) => void;
	const promise = new Promise<PartnerDto>((resolve) => (answer = resolve));
	return { promise, answer };
}

function checkedCell(id: string) {
	return screen.getByTestId(`admin-partner-checked-${id}`).textContent ?? '';
}

async function openMenu(id: string) {
	await fireEvent.click(screen.getByTestId(`admin-partner-actions-${id}`));
}

/** Open a row's menu and click "Check now". */
async function checkNow(id: string) {
	await openMenu(id);
	await fireEvent.click(await screen.findByTestId(`admin-partner-actions-${id}-check`));
}

async function checkEntry(id: string) {
	return (await screen.findByTestId(`admin-partner-actions-${id}-check`)) as HTMLButtonElement;
}

/** The result lines above the list, top to bottom. */
function resultLines(): string[] {
	return screen
		.queryAllByTestId('admin-partners-note')
		.map((line) => line.textContent?.trim() ?? '');
}

function mountTable(partners: PartnerDto[] = [aurora, borealis]) {
	return render(PartnerTable, {
		props: { partners, onchanged: vi.fn(), onremoved: vi.fn() }
	});
}

beforeEach(() => {
	vi.clearAllMocks();
});

// Pin: "Check now" on a second partner while the first is still being
// asked. The table remembered ONE busy row, so starting the second took
// "Working…" off the first, and the second's answer gave the first row its
// "Check now" back while its own check was still out: a row that looks
// idle and can be asked twice. Each row is busy from its own click until
// its own answer, whatever the others do. A partner's server may take its
// time, so two at once is what an administrator checking a list does.
it('keeps a row "Working…" until its own check answers, whatever another row does', async () => {
	const first = pendingCheck();
	const second = pendingCheck();
	m(checkPartner).mockImplementation((id: string) =>
		id === 'p1' ? first.promise : second.promise
	);
	render(PartnerTable, {
		props: { partners: [aurora, borealis], onchanged: vi.fn(), onremoved: vi.fn() }
	});

	await checkNow('p1');
	await waitFor(() => expect(checkedCell('p1')).toContain('Working…'));
	await checkNow('p2');
	await waitFor(() => expect(checkedCell('p2')).toContain('Working…'));
	// Starting the second did not end the first.
	expect(checkedCell('p1')).toContain('Working…');

	second.answer(borealis);
	await waitFor(() => expect(checkedCell('p2')).not.toContain('Working…'));
	// Nor did the second's answer: the first is still out, and still locked.
	expect(checkedCell('p1')).toContain('Working…');
	await openMenu('p1');
	expect((await checkEntry('p1')).disabled).toBe(true);
	await openMenu('p1');
	// The row that did answer can be asked again.
	await openMenu('p2');
	expect((await checkEntry('p2')).disabled).toBe(false);

	first.answer(aurora);
	await waitFor(() => expect(checkedCell('p1')).not.toContain('Working…'));
	expect(checkPartner).toHaveBeenCalledTimes(2);
});

// Pin: two checks at once, two results. The table had ONE result line for
// the whole list, so of two checks that were out together only the answer
// that came back last could be read: the second replaced the first, and
// here the first is the one that matters (its server did not answer). Each
// partner keeps its own line, in the order the answers came.
it('keeps the result of each check when two run at once', async () => {
	const first = pendingCheck();
	const second = pendingCheck();
	m(checkPartner).mockImplementation((id: string) =>
		id === 'p1' ? first.promise : second.promise
	);
	mountTable();

	await checkNow('p1');
	await checkNow('p2');
	await waitFor(() => expect(checkedCell('p2')).toContain('Working…'));
	expect(resultLines()).toEqual([]);

	first.answer({ ...aurora, last_error: 'unreachable' });
	await waitFor(() =>
		expect(resultLines()).toEqual(['Aurora GmbH: Did not answer the last check.'])
	);

	second.answer(borealis);
	await waitFor(() =>
		expect(resultLines()).toEqual([
			'Aurora GmbH: Did not answer the last check.',
			"Borealis Ltd's server answered the check."
		])
	);
});

// Pin: starting something for one partner leaves the other's result alone.
// The one line was wiped by every new check, so a result vanished the moment
// the administrator moved on to the next row, read or not. A partner's line
// now goes only when something new starts for that partner: its own next
// check takes it away (it is being asked again), another partner's does not.
it('takes a result away only when its own partner is checked again', async () => {
	const again = pendingCheck();
	const second = pendingCheck();
	m(checkPartner)
		.mockResolvedValueOnce({ ...aurora, last_error: 'unreachable' })
		.mockImplementation((id: string) => (id === 'p1' ? again.promise : second.promise));
	mountTable();

	await checkNow('p1');
	await waitFor(() =>
		expect(resultLines()).toEqual(['Aurora GmbH: Did not answer the last check.'])
	);

	await checkNow('p2');
	await waitFor(() => expect(checkedCell('p2')).toContain('Working…'));
	expect(resultLines()).toEqual(['Aurora GmbH: Did not answer the last check.']);

	await checkNow('p1');
	await waitFor(() => expect(checkedCell('p1')).toContain('Working…'));
	expect(resultLines()).toEqual([]);

	second.answer(borealis);
	again.answer(aurora);
	await waitFor(() =>
		expect(resultLines()).toEqual([
			"Borealis Ltd's server answered the check.",
			"Aurora GmbH's server answered the check."
		])
	);
});

// Pin: with a line per partner, every line has to say whose it is. The
// sentences for an answer always named the partner; a refusal was the bare
// reason ("You are not allowed to do that"), which was enough while there
// was one line and the last click to read it against. Beside another
// partner's line it would not say which check was refused.
it('names the partner in a refusal, beside another partner’s result', async () => {
	m(checkPartner).mockImplementation(async (id: string) => {
		if (id === 'p1') throw new Error('You are not allowed to do that');
		return borealis;
	});
	mountTable();

	await checkNow('p1');
	await checkNow('p2');

	await waitFor(() =>
		expect(resultLines()).toEqual([
			'Aurora GmbH: You are not allowed to do that',
			"Borealis Ltd's server answered the check."
		])
	);
	const [refusal, answer] = screen.getAllByTestId('admin-partners-note');
	expect(refusal.getAttribute('role')).toBe('alert');
	expect(answer.getAttribute('role')).toBe('status');
});

// Pin: the line about a partner that was removed. Nothing can start for a
// removed partner, so with a line per partner nothing would ever take
// "…is no longer a partner organization." away, and it would sit above the
// list for as long as the page is open. It goes with the next thing done on
// the list; the lines of partners still listed stay.
it('drops the line about a removed partner with the next action on the list', async () => {
	m(removePartner).mockResolvedValue(undefined);
	m(checkPartner).mockImplementation(async (id: string) => (id === 'p2' ? borealis : aurora));
	const cirrus = partner('p3', { display_name: 'Cirrus AG', host: 'cirrus.example' });
	const view = mountTable([aurora, borealis, cirrus]);

	await checkNow('p2');
	await waitFor(() => expect(resultLines()).toEqual(["Borealis Ltd's server answered the check."]));

	await openMenu('p1');
	await fireEvent.click(await screen.findByTestId('admin-partner-actions-p1-remove'));
	await fireEvent.click(await screen.findByTestId('admin-partner-remove-submit'));
	await waitFor(() => expect(removePartner).toHaveBeenCalledWith('p1'));
	// The card that owns the list takes the partner out of it.
	await view.rerender({ partners: [borealis, cirrus] });
	await waitFor(() =>
		expect(resultLines()).toEqual([
			"Borealis Ltd's server answered the check.",
			'Aurora GmbH is no longer a partner organization.'
		])
	);

	const third = pendingCheck();
	m(checkPartner).mockImplementation(() => third.promise);
	await checkNow('p3');
	await waitFor(() => expect(checkedCell('p3')).toContain('Working…'));
	expect(resultLines()).toEqual(["Borealis Ltd's server answered the check."]);
	third.answer(cirrus);
	await waitFor(() => expect(checkedCell('p3')).not.toContain('Working…'));
});

/** What the server answers for a partner it no longer has. */
function gone() {
	return new ApiError(
		404,
		'Not Found',
		'/api/admin/partners/p1',
		'NotFound',
		'Partner not found: p1'
	);
}

// Pin: a partner another administrator removed while this page was open. The
// server answers 404 to whatever is done with its row; the line read "Aurora
// GmbH: That item no longer exists." and the row stayed, "Active", to be
// tried again for the same answer. The row goes and the line says why.
it('takes a partner the server no longer has off the list, and says so', async () => {
	m(checkPartner).mockRejectedValue(gone());
	const onremoved = vi.fn();
	const onchanged = vi.fn();
	const view = render(PartnerTable, {
		props: { partners: [aurora, borealis], onchanged, onremoved }
	});

	await checkNow('p1');

	await waitFor(() => expect(onremoved).toHaveBeenCalledWith('p1'));
	expect(onchanged).not.toHaveBeenCalled();
	await view.rerender({ partners: [borealis] });
	expect(resultLines()).toEqual([
		'Aurora GmbH is not on the list any more. Another administrator may have removed it.'
	]);
});

// The same from a dialog: it closes, since there is nothing left to try. A
// 404 to "Remove" is what was asked for, done by somebody else.
it('closes the dialog when the partner it asks about is gone', async () => {
	m(removePartner).mockRejectedValue(gone());
	const onremoved = vi.fn();
	render(PartnerTable, { props: { partners: [aurora, borealis], onchanged: vi.fn(), onremoved } });

	await openMenu('p1');
	await fireEvent.click(await screen.findByTestId('admin-partner-actions-p1-remove'));
	await fireEvent.click(await screen.findByTestId('admin-partner-remove-submit'));

	await waitFor(() => expect(onremoved).toHaveBeenCalledWith('p1'));
	expect(screen.queryByTestId('admin-partner-remove-dialog')).toBeNull();
	expect(resultLines()).toEqual([
		'Aurora GmbH is not on the list any more. Another administrator may have removed it.'
	]);
});
