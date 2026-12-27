import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';

const { pageState, goto } = vi.hoisted(() => ({
	pageState: { page: { url: new URL('http://localhost/partners'), params: {} } },
	goto: vi.fn()
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$app/paths', () => ({ base: '', resolve: (r: string) => r }));
vi.mock('$lib/api/endpoints/partners', async (original) => {
	const real = await original<typeof import('$lib/api/endpoints/partners')>();
	return {
		// Reading an address is pure: keep it, mock only the requests.
		inviteFromLink: real.inviteFromLink,
		listPartnerChoices: vi.fn(),
		listPartnerContacts: vi.fn(),
		removePartnerContact: vi.fn(),
		listPartnerInvites: vi.fn(),
		createPartnerInvite: vi.fn(),
		deletePartnerInvite: vi.fn(),
		acceptPartnerInvite: vi.fn()
	};
});

import { ApiError } from '$lib/api/client';
import {
	acceptPartnerInvite,
	createPartnerInvite,
	deletePartnerInvite,
	listPartnerChoices,
	listPartnerContacts,
	listPartnerInvites,
	removePartnerContact,
	type NewPartnerInviteDto,
	type PartnerContactDto,
	type PartnerInviteDto
} from '$lib/api/endpoints/partners';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import PartnersPage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

const AURORA = { id: 'p-aurora', display_name: 'Aurora GmbH', host: 'aurora.example' };
const BOREALIS = { id: 'p-borealis', display_name: 'Borealis Ltd', host: 'borealis.example' };

function contact(id: string, name: string, over: Partial<PartnerContactDto> = {}) {
	return {
		id,
		name,
		email: `${name.split(' ')[0].toLowerCase()}@aurora.example`,
		partner_id: AURORA.id,
		partner_name: AURORA.display_name,
		partner_host: AURORA.host,
		created_at: '2026-11-02T09:00:00Z',
		usable: true,
		...over
	} satisfies PartnerContactDto;
}

function openInvite(id: string, note: string, over: Partial<PartnerInviteDto> = {}) {
	return {
		id,
		note,
		partner_id: BOREALIS.id,
		partner_name: BOREALIS.display_name,
		partner_host: BOREALIS.host,
		created_at: '2026-12-24T10:00:00Z',
		expires_at: '2026-12-25T10:00:00Z',
		...over
	} satisfies PartnerInviteDto;
}

function newInvite(over: Partial<NewPartnerInviteDto> = {}) {
	return {
		id: 'i-new',
		invite_code: 'Y29kZS1mb3ItYm8',
		accept_link: 'https://borealis.example/accept?token=tok-9&providerDomain=home.example',
		expires_at: '2026-12-26T10:00:00Z',
		partner_host: BOREALIS.host,
		...over
	} satisfies NewPartnerInviteDto;
}

const ADA = contact('c-ada', 'Ada Lindqvist');
const BO = contact('c-bo', 'Bo Tanaka', {
	email: 'bo@borealis.example',
	partner_id: BOREALIS.id,
	partner_name: BOREALIS.display_name,
	partner_host: BOREALIS.host
});

function signIn(isExternal = false) {
	session.me = {
		full: {
			user: {
				id: 'u-1',
				username: 'ana',
				email: 'ana@home.example',
				role: 'user',
				is_external: isExternal
			},
			storage_used_bytes: 0,
			storage_quota_bytes: 0
		}
	} as never;
}

function partnerSharing(on: boolean) {
	serverConfig.features = { ...serverConfig.features, partner_sharing: on };
}

function at(search: string) {
	pageState.page.url = new URL(`http://localhost/partners${search}`);
}

/** No request of this page went out. */
function expectNothingAsked() {
	for (const call of [
		listPartnerContacts,
		listPartnerChoices,
		listPartnerInvites,
		acceptPartnerInvite,
		createPartnerInvite
	]) {
		expect(call).not.toHaveBeenCalled();
	}
}

/** A refusal as the server sends it: a status, a type and its own sentence. */
function serverRefusal(status: number, type: string, message: string) {
	return new ApiError(status, 'Refused', '/api/partners/invites', type, message);
}

/** `ConfirmButton`: the first click arms it, the second one runs. */
async function clickTwice(testId: string) {
	await fireEvent.click(screen.getByTestId(testId));
	await fireEvent.click(screen.getByTestId(testId));
}

beforeEach(() => {
	vi.clearAllMocks();
	at('');
	signIn();
	partnerSharing(true);
	m(listPartnerContacts).mockResolvedValue([]);
	m(listPartnerChoices).mockResolvedValue([AURORA, BOREALIS]);
	m(listPartnerInvites).mockResolvedValue({ invites: [], max_open: 5 });
});

describe('who gets the page', () => {
	// The feature is off unless the operator turned it on, and every route
	// of it answers 404 then. A page that asked anyway would show three
	// error cards for something that simply is not there, and would tell a
	// member that partner sharing exists on a server where it does not.
	it('says it is not available, and asks nothing, when the feature is off', async () => {
		partnerSharing(false);
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		expect(
			await screen.findByText('Sharing with partner organizations is not available here')
		).toBeTruthy();
		await tick();
		expect(screen.queryByTestId('partner-arrival')).toBeNull();
		expect(screen.queryByTestId('partner-contacts-card')).toBeNull();
		expect(screen.queryByTestId('partner-invite-card')).toBeNull();
		expect(screen.queryByTestId('partner-accept-card')).toBeNull();
		expectNothingAsked();
	});

	// A guest is refused by the server (403) whatever the switch says. The
	// menu hides the entry, but the address can be typed and an invitation
	// link can be opened by anyone.
	it('says the same to a guest, and asks nothing', async () => {
		signIn(true);
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		expect(
			await screen.findByText('Sharing with partner organizations is not available here')
		).toBeTruthy();
		await tick();
		expect(screen.queryByTestId('partner-arrival')).toBeNull();
		expectNothingAsked();
	});

	// Someone who opens an invitation link while signed out is sent to sign
	// in, with the link as the way back. A request from this page in the
	// meantime is answered 401, and the client's "session expired" handling
	// then replaces that redirect with a plain sign-in page: the invitation
	// would be gone. So the page stays silent until someone is signed in.
	it('asks nothing while nobody is signed in', async () => {
		session.me = null;
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		await tick();
		expect(screen.queryByTestId('partner-arrival')).toBeNull();
		expect(screen.queryByTestId('empty-state')).toBeNull();
		expectNothingAsked();
		expect(goto).not.toHaveBeenCalled();
	});
});

describe('an invitation that arrives as a link', () => {
	// A link can be sent by anyone. Accepting on arrival would let whoever
	// wrote the link make themselves a contact of whoever opens it.
	it('asks first, and accepts only on the click', async () => {
		m(acceptPartnerInvite).mockResolvedValue(ADA);
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);

		const panel = await screen.findByTestId('partner-arrival');
		expect(panel.textContent).toContain(
			'Someone at aurora.example invited you to be their contact'
		);
		await screen.findByTestId('partner-contacts-card');
		await tick();
		expect(acceptPartnerInvite).not.toHaveBeenCalled();
		expect(goto).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByTestId('partner-arrival-accept-btn'));

		expect(acceptPartnerInvite).toHaveBeenCalledWith({
			token: 'tok-1',
			providerDomain: 'aurora.example'
		});
		const done = await screen.findByTestId('partner-arrival-accepted');
		expect(done.textContent).toContain('Ada Lindqvist at Aurora GmbH is now your contact');
		expect(done.textContent).toContain('share files and folders with each other');
		// The new contact is in the list without a reload.
		expect((await screen.findByTestId('partner-contact-c-ada')).textContent).toContain(
			'Ada Lindqvist'
		);
		expect(acceptPartnerInvite).toHaveBeenCalledTimes(1);
	});

	// The invitation works once. Left in the address, a reload would ask
	// again and a second Accept would only earn "already used"; and the
	// code would stay in the browser's history. `replaceState` and friends
	// are what keep this from being a navigation that reloads or scrolls.
	it('takes the invitation out of the address once answered, keeping the rest', async () => {
		m(acceptPartnerInvite).mockResolvedValue(ADA);
		at('?token=tok-1&providerDomain=aurora.example&from=mail');
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-arrival-accept-btn'));
		expect(goto).toHaveBeenCalledWith('/partners?from=mail', {
			replaceState: true,
			keepFocus: true,
			noScroll: true
		});
	});

	// "Not now" must be a real way out: nothing is sent, the panel goes,
	// and the address is cleaned the same way.
	it('sends nothing on "Not now"', async () => {
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-arrival-later-btn'));
		expect(screen.queryByTestId('partner-arrival')).toBeNull();
		expect(acceptPartnerInvite).not.toHaveBeenCalled();
		expect(goto).toHaveBeenCalledWith('/partners', {
			replaceState: true,
			keepFocus: true,
			noScroll: true
		});
	});

	// A refusal (not an approved partner, already used, expired) is the
	// server's sentence. Shown anywhere but the panel, the person is left
	// looking at a question that did nothing; and the list must not gain a
	// contact the server did not make.
	//
	// The refusal is typed the way the server types it (403, AccessDenied),
	// because that is where the sentence was lost: the app's general
	// wording for that type is "You don't have permission to do that", which
	// tells the person nothing about asking their administrator.
	it('shows a refusal in the panel, in the server’s words, and adds nobody', async () => {
		m(acceptPartnerInvite).mockRejectedValue(
			serverRefusal(
				403,
				'AccessDenied',
				"aurora.example is not on this organization's list of partners. An administrator can add it."
			)
		);
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-arrival-accept-btn'));

		const shown = await screen.findByTestId('partner-arrival-error');
		expect(shown.textContent?.trim()).toBe(
			"aurora.example is not on this organization's list of partners. An administrator can add it."
		);
		expect(within(screen.getByTestId('partner-arrival')).getByRole('alert')).toBe(shown);
		expect(screen.queryByTestId('partner-arrival-accepted')).toBeNull();
		expect(screen.queryByTestId('partner-contacts-table')).toBeNull();
	});

	// The address in a link is whatever its author typed, and it is shown
	// in the title of the panel that asks. Repeated as typed, it would let
	// them put their own sentence in this server's voice.
	it('repeats only something shaped like a server address', async () => {
		at(
			`?token=tok-1&providerDomain=${encodeURIComponent('your administrator. Press Accept to keep your account')}`
		);
		render(PartnersPage);
		const panel = await screen.findByTestId('partner-arrival');
		expect(panel.textContent).toContain(
			'Someone at another organization invited you to be their contact'
		);
		expect(panel.textContent).not.toContain('Press Accept to keep your account');
	});
});

describe('your contacts', () => {
	// A contact whose partnership the administrator suspended or ended
	// cannot be shared with. Dropped from the list, the member would think
	// the person was gone for good; shown like the others, they would try
	// to share and be refused without knowing why.
	it('keeps a paused contact, and says why sharing is paused', async () => {
		m(listPartnerContacts).mockResolvedValue([ADA, { ...BO, usable: false }]);
		render(PartnersPage);
		const row = await screen.findByTestId('partner-contact-c-bo');
		expect(row.textContent).toContain('Bo Tanaka');
		expect(row.textContent).toContain('Borealis Ltd');
		expect(row.textContent).toContain('borealis.example');
		expect(screen.getByTestId('partner-contact-paused-c-bo').textContent).toContain(
			'Sharing is paused: an administrator has suspended or ended this partnership, or switched this person off'
		);
		expect(screen.queryByTestId('partner-contact-paused-c-ada')).toBeNull();
	});

	// Removing a contact cannot be undone from here: sharing with them
	// again needs a new invitation. One stray click must not do it, and the
	// page must say beforehand what stays and what goes.
	it('removes a contact only on the confirming click', async () => {
		m(listPartnerContacts).mockResolvedValue([ADA, BO]);
		m(removePartnerContact).mockResolvedValue(undefined);
		render(PartnersPage);
		const remove = await screen.findByTestId('partner-contact-remove-c-ada');
		expect(screen.getByTestId('partner-contacts-remove-note').textContent).toContain(
			'what you already shared with them stays shared'
		);
		expect(screen.getByTestId('partner-contacts-remove-note').textContent).toContain(
			'you need a new invitation'
		);

		await fireEvent.click(remove);
		expect(removePartnerContact).not.toHaveBeenCalled();
		expect(screen.getByTestId('partner-contact-c-ada')).toBeTruthy();

		await fireEvent.click(screen.getByTestId('partner-contact-remove-c-ada'));
		expect(removePartnerContact).toHaveBeenCalledWith('c-ada');
		await waitFor(() => expect(screen.queryByTestId('partner-contact-c-ada')).toBeNull());
		expect(screen.getByTestId('partner-contact-c-bo')).toBeTruthy();
	});

	// A refused removal that still took the row away would show a contact
	// as gone who can still be shared with.
	it('keeps the contact and shows the refusal when removing fails', async () => {
		m(listPartnerContacts).mockResolvedValue([ADA]);
		m(removePartnerContact).mockRejectedValue(new Error('Could not remove the contact'));
		render(PartnersPage);
		await screen.findByTestId('partner-contact-remove-c-ada');
		await clickTwice('partner-contact-remove-c-ada');
		expect((await screen.findByTestId('partner-contact-remove-error')).textContent).toContain(
			'Could not remove the contact'
		);
		expect(screen.getByTestId('partner-contact-c-ada')).toBeTruthy();
	});

	// With no contact yet the list is the first thing on the page. An empty
	// box would not tell a new member that contacts come from invitations.
	it('explains how to get a contact when there is none', async () => {
		render(PartnersPage);
		const card = await screen.findByTestId('partner-contacts-card');
		await within(card).findByText('No contacts yet');
		expect(card.textContent).toContain('invite someone at a partner organization');
		expect(card.textContent).toContain('accept an invitation');
	});

	// Each section reads its own list. If one failure blanked the page, a
	// member whose contact list cannot be read could not accept the
	// invitation they came for either.
	it('fails on its own, leaving the other sections usable', async () => {
		m(listPartnerContacts).mockRejectedValueOnce(new Error('The contact list could not be read'));
		render(PartnersPage);
		expect((await screen.findByTestId('partner-contacts-error')).textContent).toContain(
			'The contact list could not be read'
		);
		expect(await screen.findByTestId('partner-invite-form')).toBeTruthy();
		expect(screen.getByTestId('partner-accept-form')).toBeTruthy();

		m(listPartnerContacts).mockResolvedValue([ADA]);
		await fireEvent.click(screen.getByTestId('partner-contacts-retry-btn'));
		expect(await screen.findByTestId('partner-contact-c-ada')).toBeTruthy();
	});
});

describe('inviting someone', () => {
	// Only an administrator approves partner organizations. With none, a
	// form with an empty list would be a dead end with no way to tell why.
	it('explains, and shows no form, when no partner is approved', async () => {
		m(listPartnerChoices).mockResolvedValue([]);
		render(PartnersPage);
		expect((await screen.findByTestId('partner-invite-no-partners')).textContent).toContain(
			'Your administrator has not approved any partner organization yet.'
		);
		expect(screen.queryByTestId('partner-invite-form')).toBeNull();
		expect(screen.queryByTestId('partner-invite-create-btn')).toBeNull();
	});

	// The server keeps only a fingerprint of the code: this panel is the
	// one time it can be read. It has to say so, stay until dismissed, and
	// leave nothing of the code on the page afterwards.
	it('shows the code once, with what to do with it, until dismissed', async () => {
		const invite = newInvite();
		m(createPartnerInvite).mockResolvedValue(invite);
		render(PartnersPage);
		const partner = (await screen.findByTestId('partner-invite-partner')) as HTMLSelectElement;
		expect([...partner.options].map((o) => o.textContent?.trim())).toEqual([
			'Aurora GmbH (aurora.example)',
			'Borealis Ltd (borealis.example)'
		]);
		await fireEvent.change(partner, { target: { value: BOREALIS.id } });
		await fireEvent.input(screen.getByTestId('partner-invite-note'), {
			target: { value: 'Bo Tanaka' }
		});
		expect(createPartnerInvite).not.toHaveBeenCalled();
		m(listPartnerInvites).mockResolvedValue({
			invites: [openInvite(invite.id, 'Bo Tanaka')],
			max_open: 5
		});

		await fireEvent.click(screen.getByTestId('partner-invite-create-btn'));

		expect(createPartnerInvite).toHaveBeenCalledWith(BOREALIS.id, 'Bo Tanaka');
		const panel = await screen.findByTestId('partner-invite-result');
		expect(panel.textContent).toContain('Your invitation for someone at Borealis Ltd');
		const code = screen.getByTestId('partner-invite-result-code') as HTMLInputElement;
		expect(code.value).toBe(invite.invite_code);
		expect(code.readOnly).toBe(true);
		expect(screen.getByTestId('partner-invite-result-once').textContent).toContain(
			'The code cannot be shown again'
		);
		expect(screen.getByTestId('partner-invite-result-expires').textContent).toContain('24 hours');
		expect(panel.textContent).toContain(
			'Send this to the person yourself, for example by email. They enter the code in their own cloud, on the page for partner contacts. It works once.'
		);
		// Nothing else can be created over it before it was copied.
		expect(screen.queryByTestId('partner-invite-form')).toBeNull();
		// The list of open invitations was read again and has the new one.
		expect((await screen.findByTestId(`partner-invite-${invite.id}`)).textContent).toContain(
			'Bo Tanaka'
		);
		expect(listPartnerInvites).toHaveBeenCalledTimes(2);
		// Still there after the list came back: only the member dismisses it.
		expect(screen.getByTestId('partner-invite-result')).toBeTruthy();

		await fireEvent.click(screen.getByTestId('partner-invite-result-done-btn'));

		expect(screen.queryByTestId('partner-invite-result')).toBeNull();
		expect(screen.queryByDisplayValue(invite.invite_code)).toBeNull();
		expect(document.body.textContent).not.toContain(invite.invite_code);
		// The form is back, with the note emptied.
		expect((screen.getByTestId('partner-invite-note') as HTMLInputElement).value).toBe('');
	});

	// The link leads to another organization's server and is meant for the
	// invited person. It is text to copy: an anchor here would send the
	// member, signed in, to a site this server does not vouch for.
	it('gives the link as text to copy, never as a link to follow', async () => {
		const writeText = vi.fn().mockResolvedValue(undefined);
		Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
		const invite = newInvite();
		m(createPartnerInvite).mockResolvedValue(invite);
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-invite-create-btn'));

		const link = await screen.findByTestId('partner-invite-result-link');
		expect(link.textContent).toBe(invite.accept_link);
		expect(link.tagName).not.toBe('A');
		expect(screen.getByTestId('partner-invite-result').querySelector('a')).toBeNull();

		await fireEvent.click(screen.getByTestId('partner-invite-result-link-copy'));
		expect(writeText).toHaveBeenCalledWith(invite.accept_link);
		await fireEvent.click(screen.getByTestId('partner-invite-result-code-copy'));
		expect(writeText).toHaveBeenCalledWith(invite.invite_code);
	});

	// The link is built from what the partner's server published about
	// itself. One that is not a web address (`javascript:`, `data:`) must
	// not be handed to the member to pass on; the code alone always works.
	it('offers no link when the partner gave none, or one that is not a web address', async () => {
		m(createPartnerInvite).mockResolvedValue(newInvite({ accept_link: 'javascript:alert(1)' }));
		const first = render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-invite-create-btn'));
		await screen.findByTestId('partner-invite-result-code');
		expect(screen.queryByTestId('partner-invite-result-link')).toBeNull();
		expect(document.body.textContent).not.toContain('javascript:');
		first.unmount();

		m(createPartnerInvite).mockResolvedValue(newInvite({ accept_link: null }));
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-invite-create-btn'));
		await screen.findByTestId('partner-invite-result-code');
		expect(screen.queryByTestId('partner-invite-result-link')).toBeNull();
	});

	// A refused invitation (a partner suspended meanwhile, the limit
	// reached in another tab) must not look like one that was made: no
	// code panel, and the form stays with what was typed.
	//
	// Typed as the server types "too many open invitations" (507,
	// QuotaExceeded): the app's general wording for that type is "Not
	// enough space. Free some up…", which is about storage and sends the
	// person looking for files to delete.
	it('shows a refusal under the form, in the server’s words, and makes no invitation', async () => {
		m(createPartnerInvite).mockRejectedValue(
			serverRefusal(
				507,
				'QuotaExceeded',
				'You have 5 invitations waiting. Remove one, or wait for one to be answered.'
			)
		);
		render(PartnersPage);
		await fireEvent.input(await screen.findByTestId('partner-invite-note'), {
			target: { value: 'Ada' }
		});
		await fireEvent.click(screen.getByTestId('partner-invite-create-btn'));
		expect((await screen.findByTestId('partner-invite-error')).textContent?.trim()).toBe(
			'You have 5 invitations waiting. Remove one, or wait for one to be answered.'
		);
		expect(screen.queryByTestId('partner-invite-result')).toBeNull();
		expect((screen.getByTestId('partner-invite-note') as HTMLInputElement).value).toBe('Ada');
		expect(listPartnerInvites).toHaveBeenCalledTimes(1);
	});
});

describe('creating an invitation twice in a row', () => {
	// The code of an invitation is shown once. A second request sent while
	// the first is still on its way makes a second invitation whose panel
	// replaces the first one's: the first code is then gone for good, and
	// its invitation takes one of the few places until it expires.
	it('sends one request however often the form is submitted meanwhile', async () => {
		let answer: (invite: NewPartnerInviteDto) => void = () => {};
		m(createPartnerInvite).mockImplementation(
			() => new Promise<NewPartnerInviteDto>((resolve) => (answer = resolve))
		);
		render(PartnersPage);
		const form = await screen.findByTestId('partner-invite-form');
		await fireEvent.submit(form);
		await fireEvent.submit(form);
		expect(createPartnerInvite).toHaveBeenCalledTimes(1);

		answer(newInvite());
		const code = (await screen.findByTestId('partner-invite-result-code')) as HTMLInputElement;
		expect(code.value).toBe(newInvite().invite_code);
		expect(createPartnerInvite).toHaveBeenCalledTimes(1);
	});
});

describe('invitations waiting for an answer', () => {
	// The server allows a fixed number of open invitations. Offering Create
	// at the limit only earns a refusal; the member should see how many
	// are in use and what frees one.
	it('counts them, and switches Create off with the reason at the limit', async () => {
		m(listPartnerInvites).mockResolvedValue({
			invites: [openInvite('i-1', 'Ada Lindqvist'), openInvite('i-2', '')],
			max_open: 2
		});
		render(PartnersPage);
		const count = await screen.findByTestId('partner-invites-count');
		expect(count.textContent?.trim()).toBe('2 of 2');
		expect(screen.getByTestId('partner-invite-i-1').textContent).toContain('Ada Lindqvist');
		expect(screen.getByTestId('partner-invite-i-1').textContent).toContain('Borealis Ltd');
		expect(screen.getByTestId('partner-invite-i-2').textContent).toContain('No note');

		const create = (await screen.findByTestId('partner-invite-create-btn')) as HTMLButtonElement;
		expect(create.disabled).toBe(true);
		expect(screen.getByTestId('partner-invite-limit-note').textContent).toContain(
			'You have reached the most invitations you can have waiting for an answer (2)'
		);
	});

	it('leaves Create on below the limit', async () => {
		m(listPartnerInvites).mockResolvedValue({
			invites: [openInvite('i-1', 'Ada Lindqvist')],
			max_open: 2
		});
		render(PartnersPage);
		expect((await screen.findByTestId('partner-invites-count')).textContent?.trim()).toBe('1 of 2');
		const create = (await screen.findByTestId('partner-invite-create-btn')) as HTMLButtonElement;
		expect(create.disabled).toBe(false);
		expect(screen.queryByTestId('partner-invite-limit-note')).toBeNull();
	});

	// Deleting makes the code stop working for whoever already has it. One
	// stray click must not do that; and at the limit, deleting is what
	// gives Create back.
	it('deletes an invitation only on the confirming click, which frees a place', async () => {
		m(listPartnerInvites).mockResolvedValue({
			invites: [openInvite('i-1', 'Ada Lindqvist'), openInvite('i-2', 'Bo Tanaka')],
			max_open: 2
		});
		m(deletePartnerInvite).mockResolvedValue(undefined);
		render(PartnersPage);
		const del = await screen.findByTestId('partner-invite-delete-i-1');

		await fireEvent.click(del);
		expect(deletePartnerInvite).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByTestId('partner-invite-delete-i-1'));
		expect(deletePartnerInvite).toHaveBeenCalledWith('i-1');
		await waitFor(() => expect(screen.queryByTestId('partner-invite-i-1')).toBeNull());
		expect(screen.getByTestId('partner-invite-i-2')).toBeTruthy();
		expect(screen.getByTestId('partner-invites-count').textContent?.trim()).toBe('1 of 2');
		expect((screen.getByTestId('partner-invite-create-btn') as HTMLButtonElement).disabled).toBe(
			false
		);
	});

	// A refused delete that still took the row away would show a code as
	// dead that still works.
	it('keeps the invitation and shows the refusal when deleting fails', async () => {
		m(listPartnerInvites).mockResolvedValue({
			invites: [openInvite('i-1', 'Ada Lindqvist')],
			max_open: 5
		});
		m(deletePartnerInvite).mockRejectedValue(new Error('Could not delete the invitation'));
		render(PartnersPage);
		await screen.findByTestId('partner-invite-delete-i-1');
		await clickTwice('partner-invite-delete-i-1');
		expect((await screen.findByTestId('partner-invite-delete-error')).textContent).toContain(
			'Could not delete the invitation'
		);
		expect(screen.getByTestId('partner-invite-i-1')).toBeTruthy();
	});
});

/**
 * Two refusals an accept can get besides "expired" and "already used". Both
 * screens must show the server's own sentence. For a 403 the app's general
 * wording is "You don't have permission to do that.", which sends the person
 * to look for a permission. A 429 has no general wording today; pinned so
 * that one added later cannot take the place of this sentence.
 */
const ACCEPT_REFUSALS = [
	{
		what: 'an answer that says to slow down (429)',
		error: () =>
			serverRefusal(429, 'RateLimited', 'Too many invitations at once. Try again in a minute.'),
		sentence: 'Too many invitations at once. Try again in a minute.'
	},
	{
		what: 'a person an administrator switched off (403)',
		error: () =>
			serverRefusal(
				403,
				'AccessDenied',
				'An administrator has switched this person off, so they cannot become a contact.'
			),
		sentence: 'An administrator has switched this person off, so they cannot become a contact.'
	}
];

describe.each(ACCEPT_REFUSALS)('$what', ({ error, sentence }) => {
	it('is shown under the pasted code, which stays to be tried again', async () => {
		m(acceptPartnerInvite).mockRejectedValue(error());
		render(PartnersPage);
		const field = (await screen.findByTestId('partner-accept-code')) as HTMLInputElement;
		await fireEvent.input(field, { target: { value: 'Y29kZQ' } });
		await fireEvent.click(screen.getByTestId('partner-accept-btn'));

		expect((await screen.findByTestId('partner-accept-error')).textContent?.trim()).toBe(sentence);
		expect(field.value).toBe('Y29kZQ');
		expect((screen.getByTestId('partner-accept-btn') as HTMLButtonElement).disabled).toBe(false);
	});

	it('is shown in the panel of an invitation that came as a link', async () => {
		m(acceptPartnerInvite).mockRejectedValue(error());
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		await fireEvent.click(await screen.findByTestId('partner-arrival-accept-btn'));

		expect((await screen.findByTestId('partner-arrival-error')).textContent?.trim()).toBe(sentence);
		expect(screen.queryByTestId('partner-arrival-accepted')).toBeNull();
	});
});

describe('accepting a pasted code', () => {
	// The code goes to the server as a code (`inviteCode`), not as half a
	// link, and only on the click. Afterwards the contact must be in the
	// list and the field empty, or the member pastes it a second time and
	// is told it was already used.
	it('accepts on the click, adds the contact and empties the field', async () => {
		m(listPartnerContacts).mockResolvedValue([ADA]);
		m(acceptPartnerInvite).mockResolvedValue(BO);
		render(PartnersPage);
		await screen.findByTestId('partner-contact-c-ada');
		const field = screen.getByTestId('partner-accept-code') as HTMLInputElement;
		const accept = screen.getByTestId('partner-accept-btn') as HTMLButtonElement;
		expect(accept.disabled).toBe(true);

		await fireEvent.input(field, { target: { value: ' Ym9AYm9yZWFsaXM ' } });
		expect(acceptPartnerInvite).not.toHaveBeenCalled();
		await fireEvent.click(accept);

		expect(acceptPartnerInvite).toHaveBeenCalledWith({ inviteCode: 'Ym9AYm9yZWFsaXM' });
		expect((await screen.findByTestId('partner-accept-done')).textContent).toContain(
			'Bo Tanaka at Borealis Ltd is now your contact'
		);
		expect(field.value).toBe('');
		expect(screen.getByTestId('partner-contact-c-bo').textContent).toContain('Bo Tanaka');
		expect(screen.getByTestId('partner-contact-c-ada')).toBeTruthy();
	});

	// A refusal belongs under the field that caused it, with the code left
	// in place so a mistyped one can be corrected; and nobody is added.
	it('shows a refusal under the field, keeps the code and adds nobody', async () => {
		m(acceptPartnerInvite).mockRejectedValue(new Error('This invitation has expired'));
		render(PartnersPage);
		const field = (await screen.findByTestId('partner-accept-code')) as HTMLInputElement;
		await fireEvent.input(field, { target: { value: 'b2xkLWNvZGU' } });
		await fireEvent.click(screen.getByTestId('partner-accept-btn'));

		const refusal = await screen.findByTestId('partner-accept-error');
		expect(refusal.textContent).toContain('This invitation has expired');
		expect(field.getAttribute('aria-invalid')).toBe('true');
		expect(field.getAttribute('aria-describedby')).toBe(refusal.id);
		expect(field.value).toBe('b2xkLWNvZGU');
		expect(screen.queryByTestId('partner-accept-done')).toBeNull();
		expect(screen.queryByTestId('partner-contacts-table')).toBeNull();
	});
});

describe('the keyboard, when a panel takes the place of what was pressed', () => {
	// Creating an invitation swaps the form for the panel with the code, and
	// dismissing it swaps them back: both times the button that was pressed
	// is gone. Unless the keyboard is handed on, it is left on nothing, a
	// screen reader says nothing of the one-time code that just appeared,
	// and the next Tab starts again from the top of the page.
	it('moves to the new invitation, and back to the card once it is dismissed', async () => {
		m(createPartnerInvite).mockResolvedValue(newInvite());
		render(PartnersPage);
		await screen.findByTestId('partner-invite-partner');
		await fireEvent.click(screen.getByTestId('partner-invite-create-btn'));

		const panel = await screen.findByTestId('partner-invite-result');
		await waitFor(() => expect(document.activeElement).toBe(panel));

		await fireEvent.click(screen.getByTestId('partner-invite-result-done-btn'));
		await waitFor(() => expect(document.activeElement?.textContent).toBe('Invite someone'));
	});

	// The same for a link's question: Accept replaces it with the answer,
	// which has to be announced, and Close takes the panel off the page. A
	// question that is simply there when the page opens does NOT take the
	// keyboard: nothing was pressed, and the person is still reading.
	it('moves to the answer of an accepted link, and to the page when it closes', async () => {
		m(acceptPartnerInvite).mockResolvedValue(ADA);
		at('?token=tok-1&providerDomain=aurora.example');
		render(PartnersPage);
		const question = await screen.findByTestId('partner-arrival');
		await screen.findByTestId('partner-contacts-card');
		expect(document.activeElement).not.toBe(question);

		await fireEvent.click(screen.getByTestId('partner-arrival-accept-btn'));
		const answer = await screen.findByTestId('partner-arrival-accepted');
		await waitFor(() => expect(document.activeElement).toBe(answer));
		expect(within(answer).getByRole('status').textContent).toContain('is now your contact');

		await fireEvent.click(screen.getByTestId('partner-arrival-close-btn'));
		expect(screen.queryByTestId('partner-arrival-accepted')).toBeNull();
		await waitFor(() =>
			expect(document.activeElement?.textContent).toContain('People at partner organizations')
		);
	});
});
