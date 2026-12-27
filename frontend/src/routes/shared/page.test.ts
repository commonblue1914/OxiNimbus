import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { ui, goto } = vi.hoisted(() => ({ ui: { notify: vi.fn() }, goto: vi.fn() }));
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
// The REAL `errorMessage`, not a stand-in that returns the message: the real
// one swaps a typed server answer for a general sentence, and a stand-in
// could not tell that apart from keeping the server's sentence, which is
// what the pins for partner contacts (last section) are about.
vi.mock('$lib/utils/errors', async (original) => {
	const real = await original<typeof import('$lib/utils/errors')>();
	return { errorToast: vi.fn(), errorMessage: real.errorMessage };
});
vi.mock('$lib/api/endpoints/grants', () => ({
	displayRole: (r: string) => r,
	expiryToIso: (v: string | null) => v,
	fetchMyShares: vi.fn(),
	notifyGrantRecipient: vi.fn(async () => ({ outcomes: [] })),
	revokeGrant: vi.fn(),
	updateGrantRole: vi.fn()
}));
vi.mock('$lib/api/endpoints/recipients', () => ({
	ensureResolvers: vi.fn(),
	resolveLabel: (_t: string, id: string) => id
}));
vi.mock('$lib/api/endpoints/shares', () => ({
	copyShareLink: vi.fn(),
	deleteShare: vi.fn(),
	getShareById: vi.fn(),
	updateShare: vi.fn()
}));
vi.mock('$lib/api/endpoints/files', () => ({ fileInlineUrl: () => '/in' }));
// Whether the role menus offer "Secure view". Off unless a test says so.
vi.mock('$lib/api/endpoints/secureView', () => ({ fetchSecureViewStatus: vi.fn() }));
// The caller's contacts at partner organizations. Only asked for where the
// operator switched partner sharing on; see the section at the end.
vi.mock('$lib/api/endpoints/partners', () => ({ listPartnerContacts: vi.fn() }));
// The account behind a person's grant: where the name of a person at a
// partner organization comes from once they are no contact of the caller's.
vi.mock('$lib/api/endpoints/users', () => ({ resolveUser: vi.fn() }));

import { ApiError } from '$lib/api/client';
import {
	fetchMyShares,
	updateGrantRole,
	revokeGrant,
	type OutgoingResourceGrant
} from '$lib/api/endpoints/grants';
import { listPartnerContacts, type PartnerContactDto } from '$lib/api/endpoints/partners';
import { ensureResolvers } from '$lib/api/endpoints/recipients';
import { fetchSecureViewStatus } from '$lib/api/endpoints/secureView';
import { updateShare } from '$lib/api/endpoints/shares';
import { resolveUser } from '$lib/api/endpoints/users';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import { errorToast } from '$lib/utils/errors';
import SharedPage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function grantItem() {
	return {
		resource_type: 'folder' as const,
		resource: {
			category: 'Folder',
			created_at: 0,
			id: 'r1',
			modified_at: 0,
			name: 'Docs',
			created_by: 'me',
			updated_by: 'me',
			parent_id: null,
			path: '/Docs',
			etag: 'e'
		},
		first_shared_at: '2024-01-01T00:00:00Z',
		grants: [
			{
				grant_id: 'g1',
				subject_type: 'user' as const,
				subject_id: 'u1',
				subject_display: 'Bob',
				role: 'viewer' as const,
				granted_at: '2024-01-01T00:00:00Z',
				expires_at: null,
				has_password: false,
				is_external: false,
				is_partner: false
			}
		]
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	m(ensureResolvers).mockResolvedValue(undefined);
	m(fetchSecureViewStatus).mockResolvedValue(false);
	// Partner sharing as the operator ships it: off, with a signed-out
	// session. The stores are real, so one test's switch must not reach the
	// next.
	serverConfig.features = { ...serverConfig.features, partner_sharing: false };
	session.me = null;
	m(listPartnerContacts).mockResolvedValue([]);
	m(resolveUser).mockResolvedValue(null);
	// `clearAllMocks` keeps an answer a test set; the next test to change a
	// role must not inherit a refusal.
	m(updateGrantRole).mockReset();
});

it('renders a swimlane for each shared resource', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	render(SharedPage);
	await waitFor(() => expect(fetchMyShares).toHaveBeenCalled());
	await screen.findByTestId('shared-kebab-g1');
});

it('changes a grant role from the kebab menu', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	m(updateGrantRole).mockResolvedValue(undefined);
	render(SharedPage);
	await fireEvent.click(await screen.findByTestId('shared-kebab-g1'));
	await fireEvent.click(await screen.findByTestId('shared-role-editor-g1'));
	await waitFor(() =>
		expect(updateGrantRole).toHaveBeenCalledWith(
			{ type: 'user', id: 'u1' },
			{ type: 'folder', id: 'r1' },
			'editor',
			null
		)
	);
});

// "Secure view" in the role menu, where the server would accept it.
it('offers "Secure view" in the role menu while it is on', async () => {
	m(fetchSecureViewStatus).mockResolvedValue(true);
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	m(updateGrantRole).mockResolvedValue(undefined);
	render(SharedPage);
	await waitFor(() => expect(fetchSecureViewStatus).toHaveBeenCalled());
	await fireEvent.click(await screen.findByTestId('shared-kebab-g1'));
	await fireEvent.click(await screen.findByTestId('shared-role-secure_viewer-g1'));
	await waitFor(() =>
		expect(updateGrantRole).toHaveBeenCalledWith(
			{ type: 'user', id: 'u1' },
			{ type: 'folder', id: 'r1' },
			'secure_viewer',
			null
		)
	);
});

it('does not offer it while it is off', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	render(SharedPage);
	await fireEvent.click(await screen.findByTestId('shared-kebab-g1'));
	await screen.findByTestId('shared-role-viewer-g1');
	expect(screen.queryByTestId('shared-role-secure_viewer-g1')).toBeNull();
});

// Pin: this page kept its own copy of the role list, without the secure
// viewer, and labelled such a grant "Can view" — a role that downloads.
// It must say "Secure view", switch or no switch.
it('labels an existing secure viewer as one', async () => {
	const it0 = grantItem();
	(it0.grants[0] as { role: string }).role = 'secure_viewer';
	m(fetchMyShares).mockResolvedValue({ items: [it0], next_cursor: null });
	render(SharedPage);
	await fireEvent.click(await screen.findByTestId('shared-kebab-g1'));
	expect(await screen.findByTestId('shared-role-secure_viewer-g1')).toBeTruthy();
	expect(screen.getAllByText('Secure view').length).toBeGreaterThan(0);
});

it('revokes access from the kebab menu', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	m(revokeGrant).mockResolvedValue(undefined);
	render(SharedPage);
	await fireEvent.click(await screen.findByTestId('shared-kebab-g1'));
	await fireEvent.click(await screen.findByTestId('shared-remove-access-g1'));
	await waitFor(() => expect(revokeGrant).toHaveBeenCalledWith('g1'));
});

// The lane header lost its "Edit sharing" text when it became an icon
// (2026-11-14), and an icon-only control with no accessible name is the
// classic way that goes wrong — invisible to a screen reader, unfindable by
// role. Queried BY NAME on purpose: a testid-only assertion would still pass
// with the aria-label dropped.
it('names the share control even though it shows only an icon', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	render(SharedPage);
	const share = await screen.findByRole('button', { name: 'Edit sharing' });
	expect(share.getAttribute('data-testid')).toBe('shared-edit-sharing-r1');
});

// The swimlane names its resource the way a list row does, which means the
// glyph carries the type tint — `file-icon--row` supplies the chip geometry
// and `file-icon--folder` the `--fk` colour. Dropping either leaves a bare
// 100×70 `.file-icon` box in the header, which is what this pins against.
it('renders the resource glyph with the list-row icon classes', async () => {
	m(fetchMyShares).mockResolvedValue({ items: [grantItem()], next_cursor: null });
	render(SharedPage);
	const lane = await screen.findByTestId('shared-lane-open-r1');
	const glyph = lane.querySelector('.file-icon');
	expect(glyph).not.toBeNull();
	expect(glyph?.classList.contains('file-icon--row')).toBe(true);
	expect(glyph?.classList.contains('file-icon--folder')).toBe(true);
});

// #924: flipping the sort while the first page was in flight let the late,
// stale page overwrite the newer one.
it('drops a stale page that resolves after a newer load', async () => {
	let resolveStale!: (v: unknown) => void;
	const fresh = { ...grantItem(), resource: { ...grantItem().resource, id: 'r2' } };
	m(fetchMyShares)
		.mockImplementationOnce(() => new Promise((r) => (resolveStale = r)))
		.mockResolvedValueOnce({ items: [fresh], next_cursor: null });
	render(SharedPage);
	await waitFor(() => expect(fetchMyShares).toHaveBeenCalledTimes(1));
	await fireEvent.click(screen.getByTestId('list-toolbar-sort-direction-btn'));
	await screen.findByTestId('shared-lane-open-r2');
	resolveStale({ items: [grantItem()], next_cursor: null });
	await new Promise((r) => setTimeout(r, 0));
	expect(screen.queryByTestId('shared-lane-open-r1')).toBeNull();
	expect(screen.getByTestId('shared-lane-open-r2')).toBeTruthy();
});

it('surfaces a load error without crashing', async () => {
	m(fetchMyShares).mockRejectedValue(new Error('boom'));
	render(SharedPage);
	await waitFor(() => expect(fetchMyShares).toHaveBeenCalled());
});

// ── Shares with a person at a partner organization ─────────────────────
//
// A share with a person at a partner organization is an ordinary grant with
// a user subject. This page listed it like any colleague's, so nothing said
// the share leaves the organization, the role menu offered roles the server
// refuses for such a person, and "Notify by email" was offered for someone
// this server cannot write to. The grant says that its subject is such a
// person (`is_partner`); the caller's contacts give the name and the
// organization, as in the share dialog.
//
// The stores are real (`serverConfig`, `session`); only the request is
// mocked. Made-up people at a made-up organization.

const ada: PartnerContactDto = {
	id: 'c-ada',
	name: 'Ada Lindqvist',
	email: 'ada@aurora.example',
	partner_id: 'p-aurora',
	partner_host: 'cloud.aurora.example',
	partner_name: 'Aurora GmbH',
	usable: true,
	created_at: '2026-12-01T09:00:00Z'
};

const ADA_ADDRESS = 'ocm-0123456789abcdef0123456789abcdef@partner.invalid';

/** The account behind Ada's grant, as `resolveUser` answers for it. */
const adaAccount = {
	id: 'c-ada',
	name: 'Ada Lindqvist (cloud.aurora.example)',
	email: '',
	image: null,
	isExternal: true,
	isOnline: false,
	partner: { name: 'Ada Lindqvist', host: 'cloud.aurora.example' }
};

/** One folder shared with a colleague (`g1`) and with Ada (`g-ada`). */
function sharedWithAda() {
	const it0 = grantItem();
	it0.grants.push({
		...it0.grants[0],
		grant_id: 'g-ada',
		subject_id: 'c-ada',
		// What the server sends for such a person: the address of the account
		// behind them, which is made up. It must never be on screen.
		subject_display: ADA_ADDRESS,
		is_external: true,
		is_partner: true
	});
	return it0;
}

function switchPartnerSharingOn(contacts: PartnerContactDto[] = [ada]) {
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
	m(listPartnerContacts).mockResolvedValue(contacts);
}

/** Render the page with Ada's share on it and wait for her row's mark. */
async function renderWithAda() {
	m(fetchMyShares).mockResolvedValue({ items: [sharedWithAda()], next_cursor: null });
	const view = render(SharedPage);
	await screen.findByTestId('shared-row-partner-g-ada');
	return view;
}

async function openKebab(grantId: string) {
	await fireEvent.click(await screen.findByTestId(`shared-kebab-${grantId}`));
	return screen.findByTestId(`shared-menu-${grantId}`);
}

function offeredRoleIds(menu: HTMLElement, grantId: string): string[] {
	return [...menu.querySelectorAll<HTMLElement>('[data-testid^="shared-role-"]')].map((el) =>
		(el.dataset.testid ?? '').replace('shared-role-', '').replace(`-${grantId}`, '')
	);
}

/** A refusal as the server words it. */
function refusal(message: string) {
	return new ApiError(403, 'Forbidden', '/api/grants', 'AccessDenied', message);
}

// THE pin for "off means absent". With partner sharing off every partner
// route answers 404: asking anyway would be a failed request each time this
// page opens. The contact list is stubbed with Ada on purpose, so this fails
// on the GATE and not on an empty list. Her share was made while the feature
// was on and is still a share with a person at a partner, so it keeps the
// mark and the short menu: it used to turn into an ordinary guest's, with
// every role on offer and an invitation email to an address that is made up.
it('asks for no contacts while partner sharing is off, and still marks the share', async () => {
	m(listPartnerContacts).mockResolvedValue([ada]);
	m(fetchMyShares).mockResolvedValue({ items: [sharedWithAda()], next_cursor: null });
	const { container } = render(SharedPage);

	const menu = await openKebab('g-ada');

	expect(listPartnerContacts).not.toHaveBeenCalled();
	expect(container.querySelectorAll('.partner-badge')).toHaveLength(1);
	expect(screen.getByTestId('shared-row-partner-g-ada')).toBeTruthy();
	expect(offeredRoleIds(menu, 'g-ada')).toEqual(['editor', 'viewer']);
	expect(screen.queryByTestId('shared-notify-g-ada')).toBeNull();
});

// A guest is refused by every partner route (403), feature on or not.
it('asks for no contacts on behalf of an external user', async () => {
	switchPartnerSharingOn();
	session.me = { full: { user: { id: 'guest-1', is_external: true } } } as never;
	m(fetchMyShares).mockResolvedValue({ items: [sharedWithAda()], next_cursor: null });
	render(SharedPage);

	await screen.findByTestId('shared-kebab-g-ada');

	expect(listPartnerContacts).not.toHaveBeenCalled();
});

// Pin: the mark. A share with a partner contact was one more row among
// colleagues, with nothing saying it reaches outside the organization. The
// row now names the person from the contact and carries the "Partner" mark
// (which organization is the next pin's); the colleague beside it is left
// alone. The contacts belong to the person, not to the listing: reloading
// the list (here by flipping the sort) must not ask for them again.
it('marks a share with a partner contact, and loads the contacts once', async () => {
	switchPartnerSharingOn();
	const { container } = await renderWithAda();

	const row = screen.getByTestId('shared-row-partner-g-ada').closest('li') as HTMLElement;
	expect(row.textContent).toContain('Ada Lindqvist');
	const badge = row.querySelector('.partner-badge');
	expect(badge?.textContent).toBe('Partner');
	expect(container.querySelectorAll('.partner-badge')).toHaveLength(1);

	await fireEvent.click(screen.getByTestId('list-toolbar-sort-direction-btn'));
	await waitFor(() => expect(fetchMyShares).toHaveBeenCalledTimes(2));
	await screen.findByTestId('shared-row-partner-g-ada');
	expect(listPartnerContacts).toHaveBeenCalledTimes(1);
});

// Pin: a contact who was removed. The share stays (the contacts page says
// so), but the page knew a partner's person only by finding them among the
// contacts: the row turned into an ordinary guest's, named by a made-up
// address, with every role on offer and "Resend invitation email" to that
// address. The grant's own `is_partner` decides now, on the row and on the
// lane; the name comes from the account behind the grant.
it('still marks a share whose contact was removed, with a name and the short menu', async () => {
	switchPartnerSharingOn([]);
	m(resolveUser).mockResolvedValue(adaAccount);
	const { container } = await renderWithAda();

	await waitFor(() =>
		expect(screen.getByTestId('shared-row-partner-g-ada').textContent).toBe('Ada Lindqvist')
	);
	expect(resolveUser).toHaveBeenCalledWith('c-ada');
	expect(screen.getByTestId('shared-row-partner-g-ada-org').textContent).toBe(
		'cloud.aurora.example'
	);
	const row = screen.getByTestId('shared-row-partner-g-ada').closest('li') as HTMLElement;
	expect(row.querySelector('.partner-badge')?.textContent).toBe('Partner');

	const menu = await openKebab('g-ada');
	expect(offeredRoleIds(menu, 'g-ada')).toEqual(['editor', 'viewer']);
	expect(screen.queryByTestId('shared-notify-g-ada')).toBeNull();
	expect(screen.getByTestId('shared-remove-access-g-ada')).toBeTruthy();

	await fireEvent.click(screen.getByTestId('list-toolbar-groupby-btn'));
	await fireEvent.click(await screen.findByTestId('list-toolbar-groupby-sharedWith-item'));
	const lane = await screen.findByTestId('shared-lane-partner-c-ada');
	await waitFor(() => expect(lane.textContent).toBe('Ada Lindqvist'));
	expect(lane.closest('header')?.querySelector('.partner-badge')).not.toBeNull();
	expect(container.textContent).not.toContain('partner.invalid');
});

// The account behind the grant can be out of sight too: a colleague made the
// share. The row says what it is rather than show an id or that address.
it('says "someone at a partner organization" when nothing else is known', async () => {
	switchPartnerSharingOn([]);
	const { container } = await renderWithAda();

	await waitFor(() =>
		expect(screen.getByTestId('shared-row-partner-g-ada').textContent).toBe(
			'Someone at a partner organization'
		)
	);
	expect(screen.queryByTestId('shared-row-partner-g-ada-org')).toBeNull();
	expect(container.textContent).not.toContain('partner.invalid');
	expect(container.textContent).not.toContain('c-ada');
});

// Pin: which organization, as text. The organization's name was the hover
// text of the "Partner" mark and nothing else, so on a phone or from the
// keyboard there was no way to learn WHERE a share went: a finger cannot
// hover and the mark cannot be focused. It is a line of text under the name
// now, as in the share dialog's list of people with access, and in both
// groupings: on the person's row under "By files" and on their lane under
// "Shared with". The mark carries no hover text of its own here, because
// the line under it says the same.
it('shows the partner organization as text, on the row and on the lane', async () => {
	switchPartnerSharingOn();
	const { container } = await renderWithAda();

	const name = screen.getByTestId('shared-row-partner-g-ada');
	const org = screen.getByTestId('shared-row-partner-g-ada-org');
	expect(org.textContent?.trim()).toBe('Aurora GmbH');
	// Under the name: after it, and not inside it or the mark.
	expect(name.compareDocumentPosition(org) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
	expect(org.closest('.partner-badge')).toBeNull();
	const row = org.closest('li') as HTMLElement;
	expect(row.querySelector('.partner-badge')?.hasAttribute('title')).toBe(false);
	// Her row alone: the colleague in the same lane belongs to no partner.
	expect(container.querySelectorAll('[data-testid$="-org"]')).toHaveLength(1);

	await fireEvent.click(screen.getByTestId('list-toolbar-groupby-btn'));
	await fireEvent.click(await screen.findByTestId('list-toolbar-groupby-sharedWith-item'));

	const laneName = await screen.findByTestId('shared-lane-partner-c-ada');
	const laneOrg = screen.getByTestId('shared-lane-partner-c-ada-org');
	expect(laneOrg.textContent?.trim()).toBe('Aurora GmbH');
	expect(laneName.compareDocumentPosition(laneOrg) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
	const header = laneOrg.closest('header') as HTMLElement;
	expect(header.querySelector('.partner-badge')?.hasAttribute('title')).toBe(false);
	// Once, on the person's lane: the rows under it are the items.
	expect(container.querySelectorAll('[data-testid$="-org"]')).toHaveLength(1);
});

// A partner that gave itself no name is shown by its address, the way the
// contacts page and the share dialog show it (`contactPartnerLabel`): the
// line must never be empty, or the row would say "Partner" and not whose.
it('shows the address of a partner organization that has no name', async () => {
	switchPartnerSharingOn([{ ...ada, partner_name: '' }]);
	await renderWithAda();

	expect(screen.getByTestId('shared-row-partner-g-ada-org').textContent?.trim()).toBe(
		'cloud.aurora.example'
	);
});

// Pin: the role menu. The server takes "view" and "edit" for a person at a
// partner and refuses every other role with 403, so "Can manage", "Can
// comment" and "Secure view" (switched on here, to prove it is the contact
// that hides it) were each an offer of a refusal. The colleague in the same
// lane keeps the full menu: the narrowing is per person, from the one list
// the share dialog narrows with (`partnerRoleChoices`).
it('offers a partner contact only the roles the server accepts', async () => {
	switchPartnerSharingOn();
	m(fetchSecureViewStatus).mockResolvedValue(true);
	await renderWithAda();
	await waitFor(() => expect(fetchSecureViewStatus).toHaveBeenCalled());

	const adaMenu = await openKebab('g-ada');
	expect(offeredRoleIds(adaMenu, 'g-ada')).toEqual(['editor', 'viewer']);

	const colleagueMenu = await openKebab('g1');
	const colleagueRoles = offeredRoleIds(colleagueMenu, 'g1');
	expect(colleagueRoles).toContain('owner');
	expect(colleagueRoles).toContain('secure_viewer');
});

// Pin: no email entry for a partner contact. This server has no mailbox for
// them (their own server tells them), so "Notify by email", or "Resend
// invitation email" when the grant is flagged external, could only report
// that nobody was written to. The share dialog leaves the button out for
// such a row and this menu does the same; the rest of the menu stays, and
// the colleague keeps the entry.
it('offers no email notice for a partner contact, external or not', async () => {
	switchPartnerSharingOn();
	const it0 = sharedWithAda();
	it0.grants[1].is_external = true;
	m(fetchMyShares).mockResolvedValue({ items: [it0], next_cursor: null });
	render(SharedPage);
	await screen.findByTestId('shared-row-partner-g-ada');

	const adaMenu = await openKebab('g-ada');
	expect(screen.queryByTestId('shared-notify-g-ada')).toBeNull();
	expect(adaMenu.textContent).not.toContain('Notify by email');
	expect(adaMenu.textContent).not.toContain('Resend invitation email');
	expect(screen.getByTestId('shared-remove-access-g-ada')).toBeTruthy();
	expect(screen.getByTestId('shared-expiry-g-ada-input')).toBeTruthy();

	await openKebab('g1');
	expect(screen.getByTestId('shared-notify-g1').textContent).toContain('Notify by email');
});

// Pin: what changes for a partner contact changes for that row alone. A
// lane often holds a group and a link beside the contact, and the grant says
// for each whether it is a partner's person: a group or a link never is, not
// even when it carries the very id of a contact, as both do here. Matched by
// id alone, the group would lose "Notify group members" and all but two of
// its roles, and the link would be drawn as a person. The group keeps its whole menu, the link keeps its own, and the
// lane carries one mark: the contact's.
it('leaves a group and a link beside a partner contact as they were', async () => {
	switchPartnerSharingOn();
	const it0 = sharedWithAda();
	const grants: OutgoingResourceGrant[] = [
		...it0.grants,
		{ ...it0.grants[0], grant_id: 'g-team', subject_type: 'group', subject_id: 'c-ada' },
		{ ...it0.grants[0], grant_id: 'g-link', subject_type: 'token', subject_id: 'c-ada' }
	];
	m(fetchMyShares).mockResolvedValue({ items: [{ ...it0, grants }], next_cursor: null });
	const { container } = render(SharedPage);
	await screen.findByTestId('shared-row-partner-g-ada');

	expect(container.querySelectorAll('.partner-badge')).toHaveLength(1);

	const teamMenu = await openKebab('g-team');
	expect(screen.getByTestId('shared-notify-g-team').textContent).toContain('Notify group members');
	expect(offeredRoleIds(teamMenu, 'g-team')).toContain('owner');

	const linkMenu = await openKebab('g-link');
	expect(screen.getByTestId('shared-copy-link-g-link')).toBeTruthy();
	expect(screen.getByTestId('shared-menu-copy-link-g-link')).toBeTruthy();
	expect(offeredRoleIds(linkMenu, 'g-link')).toEqual([]);
});

// Pin: a link's end date past the longest the drive allows is refused, and the
// input kept the refused date beside a row that showed the real one.
it('puts a link’s end date back when the change is refused', async () => {
	const it0 = grantItem();
	const link: OutgoingResourceGrant = {
		...it0.grants[0],
		grant_id: 'g-link',
		subject_type: 'token',
		subject_id: 's1'
	};
	m(fetchMyShares).mockResolvedValue({ items: [{ ...it0, grants: [link] }], next_cursor: null });
	const denied = refusal('Public links from this drive last at most 7 days.');
	m(updateShare).mockRejectedValueOnce(denied);
	render(SharedPage);

	await openKebab('g-link');
	const date = screen.getByTestId('shared-link-expiry-g-link-input') as HTMLInputElement;
	await fireEvent.change(date, { target: { value: '2099-12-31' } });

	await waitFor(() => expect(errorToast).toHaveBeenCalledWith(denied));
	await waitFor(() => expect(date.value).toBe(''));
});

// Pin: a refused change for a partner contact is worded by the server, which
// names what is wrong. Through the general toast it became "You don't have
// permission to do that", which is false when the partner is merely
// switched off. `partnerErrorMessage` keeps the sentence, as in the dialog.
it('words a refused role change for a partner contact in the server’s own sentence', async () => {
	switchPartnerSharingOn();
	m(updateGrantRole).mockRejectedValue(
		refusal('Sharing with Aurora GmbH is switched off at the moment.')
	);
	await renderWithAda();

	await openKebab('g-ada');
	await fireEvent.click(screen.getByTestId('shared-role-editor-g-ada'));

	await waitFor(() =>
		expect(ui.notify).toHaveBeenCalledWith(
			'Sharing with Aurora GmbH is switched off at the moment.',
			'error'
		)
	);
	expect(errorToast).not.toHaveBeenCalled();
});

// The end date is changed through the same call and is refused the same way.
it('words a refused end date for a partner contact the same way', async () => {
	switchPartnerSharingOn();
	m(updateGrantRole).mockRejectedValue(refusal('Aurora GmbH did not accept the request.'));
	await renderWithAda();

	await openKebab('g-ada');
	await fireEvent.change(screen.getByTestId('shared-expiry-g-ada-input'), {
		target: { value: '2027-01-31' }
	});

	await waitFor(() =>
		expect(ui.notify).toHaveBeenCalledWith('Aurora GmbH did not accept the request.', 'error')
	);
	expect(errorToast).not.toHaveBeenCalled();
	// Pin: the input kept the refused date, so the menu showed an end date
	// that was never stored.
	await waitFor(() =>
		expect((screen.getByTestId('shared-expiry-g-ada-input') as HTMLInputElement).value).toBe('')
	);
});

// The other half: a colleague's refused change keeps the general toast it
// always had. Keeping the server's sentence is for partner contacts only,
// where the server writes it for the person.
it('leaves a colleague’s refused change to the general toast', async () => {
	switchPartnerSharingOn();
	const denied = refusal('caller lacks Manage on folder r1');
	m(updateGrantRole).mockRejectedValue(denied);
	await renderWithAda();

	await openKebab('g1');
	await fireEvent.click(screen.getByTestId('shared-role-editor-g1'));

	await waitFor(() => expect(errorToast).toHaveBeenCalledWith(denied));
	expect(ui.notify).not.toHaveBeenCalled();
});

// The contacts are an addition to this page. If their request fails (the
// switch went off under an open tab, the network dropped) the list of
// shares must still show: no toast, and the mark, which the grant carries.
// Only the organization's name is lost, its address stands in for it.
it('still lists the shares when the contacts cannot be loaded', async () => {
	switchPartnerSharingOn();
	m(listPartnerContacts).mockRejectedValue(new Error('Not found'));
	m(fetchMyShares).mockResolvedValue({ items: [sharedWithAda()], next_cursor: null });
	m(resolveUser).mockResolvedValue(adaAccount);
	const { container } = render(SharedPage);

	await screen.findByTestId('shared-kebab-g-ada');
	await waitFor(() => expect(listPartnerContacts).toHaveBeenCalled());

	expect(container.querySelectorAll('.partner-badge')).toHaveLength(1);
	await waitFor(() =>
		expect(screen.getByTestId('shared-row-partner-g-ada-org').textContent).toBe(
			'cloud.aurora.example'
		)
	);
	expect(errorToast).not.toHaveBeenCalled();
	expect(ui.notify).not.toHaveBeenCalled();
});

// Grouped by "Shared with", the person is the lane's header and the rows
// under it are the items. The mark has to be on the person there too, or
// switching the grouping would make a share outside the organization look
// like one inside it.
it('marks the partner contact on their lane when grouped by "Shared with"', async () => {
	switchPartnerSharingOn();
	await renderWithAda();

	await fireEvent.click(screen.getByTestId('list-toolbar-groupby-btn'));
	await fireEvent.click(await screen.findByTestId('list-toolbar-groupby-sharedWith-item'));

	const name = await screen.findByTestId('shared-lane-partner-c-ada');
	expect(name.textContent).toContain('Ada Lindqvist');
	const header = name.closest('header') as HTMLElement;
	expect(header.querySelector('.partner-badge')?.textContent).toBe('Partner');
	// The colleague's lane is a person's lane without the mark.
	expect(document.querySelectorAll('.partner-badge')).toHaveLength(1);
});

// Pin: the phone rules stand last in this page's style sheet. A media query
// adds no weight to a rule, so a base rule for the same class further down
// wins: `.ms-row__identity { flex: 1 }` did, over the phone rule that gives a
// person's name a line of its own, and on a phone the name was squeezed
// beside the role and the end date to some 70px. No layout happens in this
// environment, so this reads the sheet; the browser walk of partner sharing
// measures the row at 390px.
it('keeps the phone rules after every other rule of the page', () => {
	const source = readFileSync(resolve('src/routes/shared/+page.svelte'), 'utf-8');
	const css = source.slice(source.lastIndexOf('<style>')).replace(/\/\*[\s\S]*?\*\//g, '');
	const phone = css.lastIndexOf('@media (width <= 640px)');
	expect(phone).toBeGreaterThan(-1);
	const rules = css.slice(phone);
	expect(rules).toMatch(/\.ms-row__identity\s*\{\s*flex:\s*1 1 100%/);
	// Walk to the brace that closes the block; only the closing tag follows.
	let depth = 0;
	let end = rules.indexOf('{');
	do {
		if (rules[end] === '{') depth++;
		if (rules[end] === '}') depth--;
		end++;
	} while (depth > 0 && end < rules.length);
	expect(rules.slice(end).trim()).toBe('</style>');
});
