import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/svelte';

const { ui } = vi.hoisted(() => ({ ui: { notify: vi.fn() } }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
vi.mock('$lib/api/endpoints/partners', () => ({
	fetchPartnerList: vi.fn(),
	setPartnerAddress: vi.fn(),
	addPartner: vi.fn(),
	updatePartner: vi.fn(),
	suspendPartner: vi.fn(),
	checkPartner: vi.fn(),
	removePartner: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import {
	addPartner,
	checkPartner,
	fetchPartnerList,
	removePartner,
	setPartnerAddress,
	suspendPartner,
	updatePartner,
	type PartnerDto,
	type PartnerListDto
} from '$lib/api/endpoints/partners';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import PartnerOrganizationsCard from './PartnerOrganizationsCard.svelte';
import { dayOf } from './partners/partnerFormat';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

const OWN = 'files.meridian.example';
const OTHER = 'cloud.meridian.example';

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

const borealis = (over: Partial<PartnerDto> = {}) =>
	partner('p2', { display_name: 'Borealis Ltd', host: 'borealis.example', ...over });

function listOf(partners: PartnerDto[], over: Partial<PartnerListDto> = {}): PartnerListDto {
	return {
		own_host: OWN,
		own_host_choices: [],
		opencloud_entry: null,
		max_partners: 20,
		partners,
		...over
	};
}

const writeText = vi.fn<(text: string) => Promise<void>>(async () => {});

/** A form control by test id, for its `value` and `disabled`. */
function field(testId: string) {
	return screen.getByTestId(testId) as HTMLInputElement;
}

/** Open a row's menu and click one of its entries. */
async function rowAction(id: string, key: string) {
	await fireEvent.click(await screen.findByTestId(`admin-partner-actions-${id}`));
	await fireEvent.click(await screen.findByTestId(`admin-partner-actions-${id}-${key}`));
}

beforeEach(() => {
	vi.clearAllMocks();
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
	Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
});

describe('when the card shows at all', () => {
	// The operator switches the whole feature on; until then every one of
	// its routes answers 404 and nothing of it may be visible. A card that
	// only relied on its page to hide it would show a title and an error the
	// first time someone mounted it elsewhere. Off means no markup and no
	// request.
	it('shows nothing and asks the server nothing while the feature is off', async () => {
		serverConfig.features = { ...serverConfig.features, partner_sharing: false };
		const { container } = render(PartnerOrganizationsCard);
		await Promise.resolve();
		expect(screen.queryByTestId('admin-partners-card')).toBeNull();
		expect(container.textContent?.trim()).toBe('');
		expect(fetchPartnerList).not.toHaveBeenCalled();
	});

	// A list that could not be loaded must not look like "no partners": an
	// administrator would add them again, or think they were gone. The
	// failure is said in the card, and nothing below it pretends to be a
	// form or a list.
	it('says a failed load in the card, and loads on "Try again"', async () => {
		m(fetchPartnerList).mockRejectedValueOnce(new Error('The partner list could not be read'));
		render(PartnerOrganizationsCard);
		expect((await screen.findByTestId('admin-partners-load-error')).textContent).toContain(
			'The partner list could not be read'
		);
		expect(screen.getByText('Partner organizations')).toBeTruthy();
		expect(screen.queryByTestId('admin-partners-add-form')).toBeNull();
		expect(screen.queryByText('No partner organizations yet')).toBeNull();

		m(fetchPartnerList).mockResolvedValue(listOf([]));
		await fireEvent.click(screen.getByTestId('admin-partners-retry'));
		expect(await screen.findByText('No partner organizations yet')).toBeTruthy();
		expect(screen.queryByTestId('admin-partners-load-error')).toBeNull();
	});
});

describe("your organization's address", () => {
	// This is the one value a partner's administrator has to type on their
	// side, so it is copied exactly as the server gave it, not retyped.
	it('shows the address and copies exactly it', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([]));
		render(PartnerOrganizationsCard);
		expect((await screen.findByTestId('admin-partners-own-host')).textContent).toBe(OWN);
		await fireEvent.click(screen.getByTestId('admin-partners-copy-host'));
		await waitFor(() => expect(writeText).toHaveBeenCalledWith(OWN));
		// One address, nothing to change it to: no "Change", no select.
		expect(screen.queryByTestId('admin-partners-change-host')).toBeNull();
		expect(screen.queryByTestId('admin-partners-address-select')).toBeNull();
		// The server sent no entry for OpenCloud, so no disclosure for one.
		expect(screen.queryByTestId('admin-partners-opencloud')).toBeNull();
	});

	// Until an address is chosen nothing can be shared, so the card says so
	// and blocks adding a partner with the reason. Choosing is the
	// administrator's act: nothing is preselected, and nothing is saved
	// before they pick one and click Save.
	it('asks for an address first, and saves only the one that was picked', async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([], { own_host: null, own_host_choices: [OWN, OTHER] })
		);
		m(setPartnerAddress).mockResolvedValue(listOf([], { own_host: OTHER }));
		render(PartnerOrganizationsCard);

		expect((await screen.findByTestId('admin-partners-address-missing')).textContent).toContain(
			'Nothing can be shared until an address is chosen'
		);
		expect(screen.getByTestId('admin-partners-add-blocked').textContent).toContain(
			'once your organization has an address'
		);
		expect(field('admin-partners-add-host').disabled).toBe(true);
		expect(field('admin-partners-add-submit').disabled).toBe(true);
		await fireEvent.submit(screen.getByTestId('admin-partners-add-form'));
		expect(addPartner).not.toHaveBeenCalled();

		const select = screen.getByTestId('admin-partners-address-select') as HTMLSelectElement;
		expect(select.value).toBe('');
		expect(field('admin-partners-address-save').disabled).toBe(true);
		await fireEvent.submit(screen.getByTestId('admin-partners-address-form'));
		expect(setPartnerAddress).not.toHaveBeenCalled();

		await fireEvent.change(select, { target: { value: OTHER } });
		expect(setPartnerAddress).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByTestId('admin-partners-address-save'));

		await waitFor(() => expect(setPartnerAddress).toHaveBeenCalledWith(OTHER));
		expect((await screen.findByTestId('admin-partners-own-host')).textContent).toBe(OTHER);
		expect(screen.queryByTestId('admin-partners-add-blocked')).toBeNull();
		expect(field('admin-partners-add-host').disabled).toBe(false);
	});

	// Where there is one organization per server the address is not a
	// choice: it comes from the server's settings. A select with nothing in
	// it would be a control that cannot work, so the card says who has to
	// act instead.
	it('says the operator has to set the address when there is nothing to choose', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([], { own_host: null }));
		render(PartnerOrganizationsCard);
		expect((await screen.findByTestId('admin-partners-address-unset')).textContent).toContain(
			"comes from the server's settings"
		);
		expect(screen.queryByTestId('admin-partners-address-select')).toBeNull();
		expect(field('admin-partners-add-submit').disabled).toBe(true);
	});

	// Changing the address breaks every partner's setup until their
	// administrator enters the new one. So it is never one stray click: it
	// sits behind "Change", says what follows, and offers Save only for a
	// different address. A refusal leaves the address the server holds on
	// screen, with the reason beside the form.
	it('changes the address only behind "Change", with the warning, and keeps it when refused', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([], { own_host_choices: [OWN, OTHER] }));
		m(setPartnerAddress).mockRejectedValue(new Error('That address belongs to someone else'));
		render(PartnerOrganizationsCard);
		await screen.findByTestId('admin-partners-own-host');
		expect(screen.queryByTestId('admin-partners-address-select')).toBeNull();

		await fireEvent.click(screen.getByTestId('admin-partners-change-host'));
		expect(screen.getByTestId('admin-partners-change-warning').textContent).toContain(
			'partners must use the new address'
		);
		const select = screen.getByTestId('admin-partners-address-select') as HTMLSelectElement;
		expect(select.value).toBe(OWN);
		expect(field('admin-partners-address-save').disabled).toBe(true);

		await fireEvent.change(select, { target: { value: OTHER } });
		expect(setPartnerAddress).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByTestId('admin-partners-address-save'));

		expect((await screen.findByTestId('admin-partners-address-error')).textContent).toContain(
			'That address belongs to someone else'
		);
		expect(setPartnerAddress).toHaveBeenCalledWith(OTHER);
		expect(screen.getByTestId('admin-partners-own-host').textContent).toBe(OWN);
	});

	// "Change" gives way to the form it opens, and the form's buttons go
	// away when it closes. Unless the keyboard is handed on each time, it is
	// left on an element that no longer exists: nothing is announced, and the
	// next Tab starts again from the top of the page.
	it('moves the keyboard into the change form, and back to "Change" on cancel', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([], { own_host_choices: [OWN, OTHER] }));
		render(PartnerOrganizationsCard);
		await fireEvent.click(await screen.findByTestId('admin-partners-change-host'));
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByTestId('admin-partners-address-select'))
		);

		await fireEvent.click(screen.getByText('Cancel'));
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByTestId('admin-partners-change-host'))
		);
		expect(screen.queryByTestId('admin-partners-address-select')).toBeNull();
		expect(setPartnerAddress).not.toHaveBeenCalled();
	});

	// Saving closes the form too. With one address to choose from there is
	// no "Change" to go back to, so the keyboard lands on "Copy": the next
	// thing an administrator does with a new address is pass it on.
	it('hands the keyboard to the address row once an address is saved', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([], { own_host: null, own_host_choices: [OWN] }));
		m(setPartnerAddress).mockResolvedValue(listOf([], { own_host: OWN, own_host_choices: [OWN] }));
		render(PartnerOrganizationsCard);
		const select = (await screen.findByTestId(
			'admin-partners-address-select'
		)) as HTMLSelectElement;
		await fireEvent.change(select, { target: { value: OWN } });
		await fireEvent.click(screen.getByTestId('admin-partners-address-save'));

		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByTestId('admin-partners-copy-host'))
		);
		expect(screen.queryByTestId('admin-partners-address-form')).toBeNull();
	});

	// The entry is pasted into another server's settings, so one changed
	// character makes it useless: it is shown and copied as the server wrote
	// it. It stays folded away, because most partners do not need it.
	it('offers the entry for OpenCloud folded away, and copies it unchanged', async () => {
		const entry = '{\n  "name": "Meridian",\n  "domain": "files.meridian.example"\n}';
		m(fetchPartnerList).mockResolvedValue(listOf([], { opencloud_entry: entry }));
		render(PartnerOrganizationsCard);
		const box = (await screen.findByTestId('admin-partners-opencloud')) as HTMLDetailsElement;
		expect(box.open).toBe(false);
		expect(screen.getByTestId('admin-partners-opencloud-entry').textContent).toBe(entry);
		await fireEvent.click(screen.getByTestId('admin-partners-copy-opencloud'));
		await waitFor(() => expect(writeText).toHaveBeenCalledWith(entry));
	});
});

describe('adding a partner', () => {
	// The server reads the address as typed (a bare name, with a port, or a
	// pasted link) and takes an absent name as "use what the partner's
	// server calls itself": sending `''` would name the partner nothing. The
	// end date is the last moment of the picked day. And because the server
	// contacts the partner first, the wait is said out loud and the form
	// cannot be sent twice.
	it("says it is asking the partner's server, then lists the partner", async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		let answer: (p: PartnerDto) => void = () => {};
		m(addPartner).mockImplementation(() => new Promise<PartnerDto>((r) => (answer = r)));
		render(PartnerOrganizationsCard);
		await screen.findByTestId('admin-partner-p1');
		expect(screen.getByTestId('admin-partners-count').textContent).toContain('1 of 20');

		await fireEvent.input(field('admin-partners-add-host'), {
			target: { value: '  https://borealis.example/  ' }
		});
		await fireEvent.input(field('admin-partners-add-end'), { target: { value: '2027-03-31' } });
		await fireEvent.click(screen.getByTestId('admin-partners-add-submit'));

		expect((await screen.findByTestId('admin-partners-add-busy')).textContent).toContain(
			"Asking the partner's server…"
		);
		expect(field('admin-partners-add-submit').disabled).toBe(true);
		expect(m(addPartner).mock.calls[0][0]).toStrictEqual({
			host: 'https://borealis.example/',
			expires_at: new Date(2027, 2, 31, 23, 59, 59, 999).toISOString()
		});
		expect(screen.queryByTestId('admin-partner-p2')).toBeNull();

		answer(borealis());
		expect(await screen.findByTestId('admin-partner-p2')).toBeTruthy();
		expect(screen.getByTestId('admin-partners-add-done').textContent).toContain('Borealis Ltd');
		expect(screen.queryByTestId('admin-partners-add-busy')).toBeNull();
		expect(field('admin-partners-add-host').value).toBe('');
		expect(screen.getByTestId('admin-partners-count').textContent).toContain('2 of 20');
	});

	it('sends the name when one was given, and no end date when none was', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([]));
		m(addPartner).mockResolvedValue(borealis());
		render(PartnerOrganizationsCard);
		await screen.findByTestId('admin-partners-add-form');
		await fireEvent.input(field('admin-partners-add-host'), {
			target: { value: 'borealis.example:8443' }
		});
		await fireEvent.input(field('admin-partners-add-name'), { target: { value: ' Borealis ' } });
		await fireEvent.click(screen.getByTestId('admin-partners-add-submit'));
		await waitFor(() => expect(addPartner).toHaveBeenCalled());
		expect(m(addPartner).mock.calls[0][0]).toStrictEqual({
			host: 'borealis.example:8443',
			display_name: 'Borealis'
		});
	});

	// The same date field as in the edit dialog: a year with a digit too
	// many is not a day, and sending the partner without it would approve
	// it for good when the administrator asked for an end.
	it('refuses an end date it cannot read instead of adding the partner without one', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([]));
		render(PartnerOrganizationsCard);
		await screen.findByTestId('admin-partners-add-form');
		await fireEvent.input(field('admin-partners-add-host'), {
			target: { value: 'borealis.example' }
		});
		await fireEvent.input(field('admin-partners-add-end'), { target: { value: '20271-03-31' } });
		await fireEvent.click(screen.getByTestId('admin-partners-add-submit'));

		expect((await screen.findByTestId('admin-partners-add-error')).textContent).toContain(
			'That end date cannot be used'
		);
		expect(addPartner).not.toHaveBeenCalled();
		expect(field('admin-partners-add-host').value).toBe('borealis.example');
	});

	// A partner that cannot be reached, does not offer sharing or is listed
	// already is refused by the server with a sentence for people. It
	// belongs in the form, with what was typed still there to correct, and
	// no row may appear for a partner that was not added.
	//
	// Typed as the server types "already listed" (409, AlreadyExists): the
	// app's general wording for that type is "An item with that name is
	// already there", which is about a file and does not say which list.
	it('shows a refusal in the form, in the server’s words, and adds nothing', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([]));
		m(addPartner).mockRejectedValue(
			new ApiError(
				409,
				'Conflict',
				'/api/admin/tenant/partners',
				'AlreadyExists',
				'borealis.example is already on the list of partner organizations.'
			)
		);
		render(PartnerOrganizationsCard);
		await screen.findByTestId('admin-partners-add-form');
		await fireEvent.input(field('admin-partners-add-host'), {
			target: { value: 'borealis.example' }
		});
		await fireEvent.click(screen.getByTestId('admin-partners-add-submit'));

		expect((await screen.findByTestId('admin-partners-add-error')).textContent?.trim()).toBe(
			'borealis.example is already on the list of partner organizations.'
		);
		expect(field('admin-partners-add-host').value).toBe('borealis.example');
		expect(screen.queryByTestId('admin-partners-add-done')).toBeNull();
		expect(screen.queryByTestId('admin-partners-table')).toBeNull();
		expect(screen.getByText('No partner organizations yet')).toBeTruthy();
		expect(ui.notify).not.toHaveBeenCalled();
	});

	// At the limit the server refuses every new partner. Offering the form
	// anyway only produces that refusal after the wait, so it is disabled up
	// front with the reason and what to do about it.
	it('is disabled at the limit, and says why', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1'), borealis()], { max_partners: 2 }));
		render(PartnerOrganizationsCard);
		expect((await screen.findByTestId('admin-partners-add-blocked')).textContent).toContain(
			'the limit of 2 partner organizations'
		);
		expect(field('admin-partners-add-host').disabled).toBe(true);
		expect(field('admin-partners-add-submit').disabled).toBe(true);
		await fireEvent.submit(screen.getByTestId('admin-partners-add-form'));
		expect(addPartner).not.toHaveBeenCalled();
	});
});

describe('the list', () => {
	// The three states an administrator acts on differently: Active (fine),
	// Suspended (resume it), Ended (its end date passed: change the date).
	// "Ended" is an ACTIVE partner the server no longer calls usable, so a
	// list reading `status` alone would call it Active. A failed check is a
	// separate fact shown under the state, in words, not as the server's
	// short code.
	it('tells active, suspended and ended apart, and words a failed check', async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([
				partner('p1'),
				borealis({ status: 'suspended', usable: false, last_error: 'unreachable' }),
				partner('p3', {
					display_name: 'Cirrus Coop',
					host: 'cirrus.example',
					usable: false,
					expires_at: '2026-06-30T21:59:59Z',
					last_error: 'old_protocol'
				}),
				partner('p4', {
					display_name: 'Delta Verein',
					host: 'delta.example',
					last_error: 'not_ocm'
				})
			])
		);
		render(PartnerOrganizationsCard);
		expect((await screen.findByTestId('admin-partner-status-p1')).textContent?.trim()).toBe(
			'Active'
		);
		expect(screen.queryByTestId('admin-partner-problem-p1')).toBeNull();
		expect(screen.getByTestId('admin-partner-status-p2').textContent).toContain('Suspended');
		expect(screen.getByTestId('admin-partner-problem-p2').textContent).toContain(
			'Did not answer the last check'
		);
		expect(screen.getByTestId('admin-partner-status-p3').textContent).toContain('Ended');
		expect(screen.getByTestId('admin-partner-problem-p3').textContent).toContain(
			'Uses an older version of the sharing protocol that is not supported'
		);
		expect(screen.getByTestId('admin-partner-problem-p4').textContent).toContain(
			'Does not offer sharing between organizations'
		);
		expect(screen.getByTestId('admin-partners-table').textContent).not.toContain('not_ocm');

		const row = within(screen.getByTestId('admin-partner-p1'));
		expect(row.getByText('Aurora GmbH')).toBeTruthy();
		expect(row.getByText('aurora.example')).toBeTruthy();
		expect(row.getByText('OxiNimbus')).toBeTruthy();
		expect(row.getByText('Sharing protocol 1.2.0')).toBeTruthy();
		expect(row.getByText('Contacts: 3')).toBeTruthy();
		expect(row.getByText('Shared with them: 5')).toBeTruthy();
		expect(row.getByText('Received from them: 2')).toBeTruthy();
		expect(screen.getByTestId('admin-partner-ends-p1').textContent).toContain('No end date');
		expect(screen.getByTestId('admin-partner-ends-p3').textContent).toContain('2026');
	});

	// A partner's name, its address and what its server calls itself are
	// written by another organization. They are text. If any of them were
	// ever rendered as markup, a partner could put a script or a fake
	// button into an administrator's screen.
	it("renders another organization's words as text, never as markup", async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([
				partner('p1', {
					display_name: '<img src=x onerror=alert(1)>',
					software: '<b>Open</b>',
					api_version: '<i>1</i>'
				})
			])
		);
		const { container } = render(PartnerOrganizationsCard);
		const row = await screen.findByTestId('admin-partner-p1');
		expect(row.textContent).toContain('<img src=x onerror=alert(1)>');
		expect(row.textContent).toContain('<b>Open</b>');
		expect(container.querySelector('img, b, i')).toBeNull();

		// The same holds in the dialog that names the partner.
		await rowAction('p1', 'remove');
		const dialog = await screen.findByTestId('admin-partner-remove-dialog');
		expect(dialog.textContent).toContain('<img src=x onerror=alert(1)>');
		expect(container.querySelector('img, b, i')).toBeNull();
	});

	// "Check now" asks the partner's server again and the row must then show
	// what the server holds: a check that failed has to turn up as a warning
	// on that row, not vanish because the request itself succeeded.
	it('puts the result of "Check now" on the row', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(checkPartner).mockResolvedValue(partner('p1', { last_error: 'unreachable' }));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'check');

		await waitFor(() => expect(checkPartner).toHaveBeenCalledWith('p1'));
		expect((await screen.findByTestId('admin-partner-problem-p1')).textContent).toContain(
			'Did not answer the last check'
		);
		expect(screen.getByTestId('admin-partners-note').textContent).toContain(
			'Aurora GmbH: Did not answer the last check.'
		);

		m(checkPartner).mockResolvedValue(partner('p1'));
		await rowAction('p1', 'check');
		await waitFor(() => expect(screen.queryByTestId('admin-partner-problem-p1')).toBeNull());
		expect(screen.getByTestId('admin-partners-note').textContent).toContain('answered the check');
	});

	// A check that could not even be asked (the session ended, the partner
	// was removed meanwhile) is the server refusing, not the partner failing.
	// It is said above the list and the row keeps what it showed.
	it('says a refused check above the list and leaves the row alone', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(checkPartner).mockRejectedValue(new Error('You are not allowed to do that'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'check');
		const note = await screen.findByTestId('admin-partners-note');
		expect(note.textContent).toContain('You are not allowed to do that');
		expect(note.getAttribute('role')).toBe('alert');
		expect(screen.getByTestId('admin-partner-status-p1').textContent?.trim()).toBe('Active');
	});
});

describe('suspending and resuming', () => {
	// Suspending stops sharing in both directions for everyone at once. It
	// must not happen on the menu click: the dialog first says what stops
	// and that nothing is deleted, and only its button sends the request.
	it('suspends only after the dialog that says what stops', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(suspendPartner).mockResolvedValue(partner('p1', { status: 'suspended', usable: false }));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'suspend');

		const dialog = await screen.findByTestId('admin-partner-suspend-dialog');
		expect(dialog.textContent).toContain(
			'Nothing will be shared with Aurora GmbH in either direction until you resume it'
		);
		expect(dialog.textContent).toContain('Nothing is deleted');
		expect(suspendPartner).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByTestId('admin-partner-suspend-submit'));
		await waitFor(() => expect(suspendPartner).toHaveBeenCalledWith('p1', true));
		await waitFor(() =>
			expect(screen.getByTestId('admin-partner-status-p1').textContent).toContain('Suspended')
		);
		expect(screen.queryByTestId('admin-partner-suspend-dialog')).toBeNull();
	});

	// Backing out of the dialog must leave the partner exactly as it was.
	it('suspends nothing when the dialog is cancelled', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'suspend');
		const modal = await screen.findByTestId('modal');
		await fireEvent.click(within(modal).getByText('Cancel'));
		expect(screen.queryByTestId('admin-partner-suspend-dialog')).toBeNull();
		expect(suspendPartner).not.toHaveBeenCalled();
		expect(screen.getByTestId('admin-partner-status-p1').textContent?.trim()).toBe('Active');
	});

	// A refused suspend stays in the dialog (a toast would fire behind it)
	// and the row keeps saying Active, because it still is.
	it('keeps a refused suspend in the dialog and the partner active', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(suspendPartner).mockRejectedValue(new Error('Aurora GmbH could not be suspended'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'suspend');
		await fireEvent.click(await screen.findByTestId('admin-partner-suspend-submit'));
		expect((await screen.findByTestId('admin-partner-suspend-error')).textContent).toContain(
			'Aurora GmbH could not be suspended'
		);
		expect(screen.getByTestId('admin-partner-suspend-dialog')).toBeTruthy();
		expect(screen.getByTestId('admin-partner-status-p1').textContent?.trim()).toBe('Active');
		expect(ui.notify).not.toHaveBeenCalled();
	});

	// A suspended partner is offered Resume, not Suspend again, and resuming
	// takes the one click: it only gives back what was there.
	it('resumes a suspended partner on the one click', async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([partner('p1', { status: 'suspended', usable: false })])
		);
		m(suspendPartner).mockResolvedValue(partner('p1'));
		render(PartnerOrganizationsCard);
		await fireEvent.click(await screen.findByTestId('admin-partner-actions-p1'));
		expect(screen.queryByTestId('admin-partner-actions-p1-suspend')).toBeNull();
		await fireEvent.click(screen.getByTestId('admin-partner-actions-p1-resume'));

		await waitFor(() => expect(suspendPartner).toHaveBeenCalledWith('p1', false));
		await waitFor(() =>
			expect(screen.getByTestId('admin-partner-status-p1').textContent?.trim()).toBe('Active')
		);
		expect(screen.getByTestId('admin-partners-note').textContent).toContain(
			'Sharing with Aurora GmbH works again.'
		);
	});
});

describe('editing a partner', () => {
	// The server REPLACES the name and the end date together, and an absent
	// end date removes it. So renaming a partner must send its end date back
	// too, exactly as it was stored: leaving it out would silently make the
	// approval open-ended, and re-deriving it from the date field would move
	// its time.
	it('sends the untouched end date back as it was when only the name changes', async () => {
		const stored = '2027-03-31T10:15:00Z';
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1', { expires_at: stored })]));
		m(updatePartner).mockResolvedValue(
			partner('p1', { display_name: 'Aurora Group', expires_at: stored })
		);
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'edit');

		const name = (await screen.findByTestId('admin-partner-edit-name')) as HTMLInputElement;
		expect(name.value).toBe('Aurora GmbH');
		// The day it falls on where the tests run, whatever the time zone.
		expect(field('admin-partner-edit-end').value).toBe(dayOf(stored));
		await fireEvent.input(name, { target: { value: ' Aurora Group ' } });
		await fireEvent.submit(screen.getByTestId('admin-partner-edit-form'));

		await waitFor(() => expect(updatePartner).toHaveBeenCalled());
		expect(m(updatePartner).mock.calls[0]).toStrictEqual([
			'p1',
			{ display_name: 'Aurora Group', expires_at: stored }
		]);
		expect(
			await within(screen.getByTestId('admin-partner-p1')).findByText('Aurora Group')
		).toBeTruthy();
		expect(screen.queryByTestId('admin-partner-edit-form')).toBeNull();
	});

	// The other half of "replaces both": changing only the end date still
	// sends the name, and the new date is the last moment of the picked day.
	it('sends the name along when only the end date changes', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(updatePartner).mockResolvedValue(partner('p1'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'edit');
		await fireEvent.input(await screen.findByTestId('admin-partner-edit-end'), {
			target: { value: '2027-06-30' }
		});
		await fireEvent.click(screen.getByTestId('admin-partner-edit-submit'));
		await waitFor(() => expect(updatePartner).toHaveBeenCalled());
		expect(m(updatePartner).mock.calls[0]).toStrictEqual([
			'p1',
			{
				display_name: 'Aurora GmbH',
				expires_at: new Date(2027, 5, 30, 23, 59, 59, 999).toISOString()
			}
		]);
	});

	// Emptying the date field is how an administrator removes the end date,
	// and the server removes it when the field is absent. Sending the old
	// value because "nothing was picked" would make the end date impossible
	// to remove.
	it('leaves the end date out when the field was emptied', async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([partner('p1', { expires_at: '2027-03-31T10:15:00Z' })])
		);
		m(updatePartner).mockResolvedValue(partner('p1'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'edit');
		await fireEvent.input(await screen.findByTestId('admin-partner-edit-end'), {
			target: { value: '' }
		});
		await fireEvent.submit(screen.getByTestId('admin-partner-edit-form'));
		await waitFor(() => expect(updatePartner).toHaveBeenCalled());
		expect(m(updatePartner).mock.calls[0]).toStrictEqual(['p1', { display_name: 'Aurora GmbH' }]);
		await waitFor(() =>
			expect(screen.getByTestId('admin-partner-ends-p1').textContent).toContain('No end date')
		);
	});

	// A date field accepts a year with a digit too many. Such a value is not
	// a day this screen can send, and "no day" is how the end date is
	// REMOVED: saving it would turn an approval that ends into one that
	// never does, silently. The dialog refuses it and sends nothing.
	it('refuses an end date it cannot read instead of removing the end date', async () => {
		m(fetchPartnerList).mockResolvedValue(
			listOf([partner('p1', { expires_at: '2027-03-31T10:15:00Z' })])
		);
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'edit');
		const end = (await screen.findByTestId('admin-partner-edit-end')) as HTMLInputElement;
		await fireEvent.input(end, { target: { value: '20271-03-31' } });
		// The field kept it: this is a value a browser really hands over.
		expect(end.value).toBe('20271-03-31');
		await fireEvent.submit(screen.getByTestId('admin-partner-edit-form'));

		expect((await screen.findByTestId('admin-partner-edit-error')).textContent).toContain(
			'That end date cannot be used'
		);
		expect(updatePartner).not.toHaveBeenCalled();
		expect(screen.getByTestId('admin-partner-ends-p1').textContent).toContain('2027');
	});

	// A refused edit stays in the dialog with what was typed, and the row
	// keeps the name the server still holds. An empty name is never sent:
	// the dialog replaces the name, so there is nothing to fall back on.
	it('keeps a refused edit in the dialog, and never sends an empty name', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(updatePartner).mockRejectedValue(new Error('That name is too long'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'edit');
		const name = (await screen.findByTestId('admin-partner-edit-name')) as HTMLInputElement;

		await fireEvent.input(name, { target: { value: '   ' } });
		expect(field('admin-partner-edit-submit').disabled).toBe(true);
		await fireEvent.submit(screen.getByTestId('admin-partner-edit-form'));
		expect(updatePartner).not.toHaveBeenCalled();

		await fireEvent.input(name, { target: { value: 'Aurora Group' } });
		await fireEvent.submit(screen.getByTestId('admin-partner-edit-form'));
		expect((await screen.findByTestId('admin-partner-edit-error')).textContent).toContain(
			'That name is too long'
		);
		expect(name.value).toBe('Aurora Group');
		expect(within(screen.getByTestId('admin-partner-p1')).getByText('Aurora GmbH')).toBeTruthy();
		expect(ui.notify).not.toHaveBeenCalled();
	});
});

describe('removing a partner', () => {
	// Removing withdraws every share in both directions and cannot be taken
	// back, so the menu entry must only ever open a dialog. The dialog says
	// so in plain words and shows what is at stake in numbers; nothing is
	// sent until its own button is clicked, and backing out sends nothing.
	it('asks first, saying what is withdrawn and how much, and removes nothing on cancel', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1'), borealis()]));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'remove');

		const dialog = await screen.findByTestId('admin-partner-remove-dialog');
		expect(dialog.textContent).toContain('Aurora GmbH (aurora.example)');
		expect(dialog.textContent).toContain(
			"Every share to and from this partner's people is withdrawn, their contacts are removed, and this cannot be undone."
		);
		expect(within(dialog).getByText('Contacts: 3')).toBeTruthy();
		expect(within(dialog).getByText('Shared with them: 5')).toBeTruthy();
		expect(within(dialog).getByText('Received from them: 2')).toBeTruthy();
		expect(removePartner).not.toHaveBeenCalled();

		await fireEvent.click(within(await screen.findByTestId('modal')).getByText('Cancel'));
		expect(screen.queryByTestId('admin-partner-remove-dialog')).toBeNull();
		expect(removePartner).not.toHaveBeenCalled();
		expect(screen.getByTestId('admin-partner-p1')).toBeTruthy();
	});

	it('removes the partner on the confirming click, and only that one', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1'), borealis()]));
		m(removePartner).mockResolvedValue(undefined);
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'remove');
		await fireEvent.click(await screen.findByTestId('admin-partner-remove-submit'));

		await waitFor(() => expect(removePartner).toHaveBeenCalledWith('p1'));
		await waitFor(() => expect(screen.queryByTestId('admin-partner-p1')).toBeNull());
		expect(removePartner).toHaveBeenCalledTimes(1);
		expect(screen.getByTestId('admin-partner-p2')).toBeTruthy();
		expect(screen.getByTestId('admin-partners-note').textContent).toContain(
			'Aurora GmbH is no longer a partner organization.'
		);
		expect(screen.getByTestId('admin-partners-count').textContent).toContain('1 of 20');
	});

	// A refused removal removed nothing. The row must stay, or the list
	// would show a partner as gone whose shares are all still live; the
	// reason is shown in the dialog that asked.
	it('keeps the partner listed when the removal is refused', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(removePartner).mockRejectedValue(new Error('Aurora GmbH could not be removed'));
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'remove');
		await fireEvent.click(await screen.findByTestId('admin-partner-remove-submit'));

		expect((await screen.findByTestId('admin-partner-remove-error')).textContent).toContain(
			'Aurora GmbH could not be removed'
		);
		expect(screen.getByTestId('admin-partner-remove-dialog')).toBeTruthy();
		expect(screen.getByTestId('admin-partner-p1')).toBeTruthy();
		expect(ui.notify).not.toHaveBeenCalled();
	});

	// Removing the last partner leaves no table: the card says there are
	// none instead of showing an empty frame.
	it('shows the empty state once the last partner is removed', async () => {
		m(fetchPartnerList).mockResolvedValue(listOf([partner('p1')]));
		m(removePartner).mockResolvedValue(undefined);
		render(PartnerOrganizationsCard);
		await rowAction('p1', 'remove');
		await fireEvent.click(await screen.findByTestId('admin-partner-remove-submit'));
		expect(await screen.findByText('No partner organizations yet')).toBeTruthy();
		expect(screen.queryByTestId('admin-partners-table')).toBeNull();
		// Pin: what became of it is still said. The line belongs to the list,
		// and went with it when the last row did.
		expect(screen.getByTestId('admin-partners-note').textContent).toContain(
			'Aurora GmbH is no longer a partner organization.'
		);
	});
});
