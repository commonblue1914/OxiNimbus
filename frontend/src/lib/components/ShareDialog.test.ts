import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { ui } = vi.hoisted(() => ({ ui: { notify: vi.fn() } }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
// `errorMessage` as well as `errorToast`: `useAsyncAction` renders the inline
// error through it, so a mock without it throws "No export is defined" on the
// FAILURE path only — invisible until a test exercises a refused grant.
// The REAL `errorMessage`, not a stand-in that returns the message: the real
// one swaps a typed server answer for a general sentence, and a stand-in hid
// that this is what happened to every refusal about a partner contact.
vi.mock('$lib/utils/errors', async (original) => {
	const real = await original<typeof import('$lib/utils/errors')>();
	return { errorToast: vi.fn(), errorMessage: real.errorMessage };
});
vi.mock('$lib/api/endpoints/shares', () => ({
	copyShareLink: vi.fn(),
	createShare: vi.fn(),
	deleteShare: vi.fn(),
	listSharesForItem: vi.fn(),
	updateShare: vi.fn()
}));
vi.mock('$lib/api/endpoints/grants', () => ({
	createGrant: vi.fn(),
	expiryToIso: (v: string | null) => v,
	displayRole: (r: string) => r,
	fetchGrantsForResource: vi.fn(),
	notifyGrantRecipient: vi.fn(),
	revokeGrant: vi.fn(),
	todayIso: () => '2026-07-22',
	updateGrantRole: vi.fn()
}));
vi.mock('$lib/api/endpoints/recipients', () => ({
	ensureResolvers: vi.fn(),
	isDirectoryAvailable: () => true,
	resolveRecipient: (_t: string, id: string) => ({ id, label: id }),
	searchRecipients: vi.fn(async () => [])
}));
// Inherited access — the ancestor walk and the file→parent lookup.
vi.mock('$lib/api/endpoints/folders', () => ({ getFolderAncestorsWithGrants: vi.fn() }));
vi.mock('$lib/api/endpoints/files', () => ({ getFile: vi.fn() }));
// The link form reads the owning drive's EFFECTIVE policies from here —
// `GET /api/drives` already resolves defaults, so no extra endpoint.
const { drivesStore } = vi.hoisted(() => ({
	drivesStore: { drives: [] as { id: string; policies: Record<string, unknown> }[], load: vi.fn() }
}));
vi.mock('$lib/stores/drives.svelte', () => ({ drives: drivesStore }));
// Whether the organization has secure view on: the dialog asks on open and
// offers "Secure view" by it. Off unless a test says otherwise.
vi.mock('$lib/api/endpoints/secureView', () => ({ fetchSecureViewStatus: vi.fn() }));
// The caller's contacts at partner organizations. Only asked for where the
// operator switched partner sharing on; see the section at the end.
vi.mock('$lib/api/endpoints/partners', () => ({ listPartnerContacts: vi.fn() }));
// The account behind a person's grant: where the name of a person at a
// partner organization comes from once they are no contact of the caller's.
vi.mock('$lib/api/endpoints/users', () => ({ resolveUser: vi.fn() }));

import { ApiError } from '$lib/api/client';
import { createShare, listSharesForItem } from '$lib/api/endpoints/shares';
import {
	createGrant,
	fetchGrantsForResource,
	revokeGrant,
	updateGrantRole
} from '$lib/api/endpoints/grants';
import { getFolderAncestorsWithGrants } from '$lib/api/endpoints/folders';
import { listPartnerContacts, type PartnerContactDto } from '$lib/api/endpoints/partners';
import { searchRecipients } from '$lib/api/endpoints/recipients';
import { fetchSecureViewStatus } from '$lib/api/endpoints/secureView';
import { resolveUser } from '$lib/api/endpoints/users';
import { errorToast } from '$lib/utils/errors';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import ShareDialog from './ShareDialog.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;
const item = { id: 'f1', name: 'doc.txt', kind: 'file' as const };

/** A folder whose access all arrives from the ancestor above it. */
const folderItem = { id: 'fold1', name: 'Sub', kind: 'folder' as const };

/**
 * Ancestor walk for `fold1`: parent `p1` carries one group grant and one
 * public link, `fold1` itself carries nothing.
 *
 * The group subject is deliberate — a `user` subject renders
 * `UserVignette`, which resolves profiles of its own accord. Groups take
 * the plain icon+label branch, so these tests exercise the inheritance
 * logic without standing up an unrelated component.
 */
const chainWithInherited = {
	ancestors: [
		{ id: 'p1', name: 'Projects', parent_id: null, drive_id: 'd1' },
		{ id: 'fold1', name: 'Sub', parent_id: 'p1', drive_id: 'd1' }
	],
	access_source: { kind: 'drive', drive: { id: 'd1', name: 'Personal', kind: 'personal' } },
	effective_grants: [
		{
			id: 'g-inherited',
			subject: { type: 'group', id: 'team-a' },
			role: 'editor',
			resource: { type: 'folder', id: 'p1' }
		}
	],
	effective_links: [
		{
			grant_id: 'lg1',
			share_id: 's9',
			name: 'Team link',
			has_password: true,
			resource: { type: 'folder', id: 'p1' }
		}
	]
};

/**
 * Same walk, but the access sits on the DRIVE rather than a folder.
 *
 * Drive-anchored grants take a different branch: they cannot link into
 * `/files` (a drive has no browsable folder URL of its own), so the chip
 * points at the drive's config page, where drive membership is actually
 * managed.
 */
const chainWithDriveInherited = {
	ancestors: [{ id: 'fold1', name: 'Sub', parent_id: null, drive_id: 'd1' }],
	access_source: { kind: 'drive', drive: { id: 'd1', name: 'Marketing', kind: 'shared' } },
	effective_grants: [
		{
			id: 'g-drive',
			subject: { type: 'group', id: 'team-a' },
			role: 'editor',
			resource: { type: 'drive', id: 'd1' }
		}
	],
	effective_links: [
		{
			grant_id: 'lg-drive',
			share_id: 's10',
			name: 'Drive-wide link',
			has_password: false,
			resource: { type: 'drive', id: 'd1' }
		}
	]
};

beforeEach(() => {
	vi.clearAllMocks();
	m(fetchSecureViewStatus).mockResolvedValue(false);
	m(fetchGrantsForResource).mockResolvedValue([]);
	m(listSharesForItem).mockResolvedValue([]);
	// Default: nothing inherited. Tests that care override it.
	m(getFolderAncestorsWithGrants).mockResolvedValue({
		ancestors: [],
		access_source: { kind: 'drive' },
		effective_grants: [],
		effective_links: []
	});
	drivesStore.drives = [];
	// Partner sharing as the operator ships it: off, with a signed-out
	// session. Every test above this file's last section runs like that, and
	// the stores are real, so one test's switch must not reach the next.
	serverConfig.features = { ...serverConfig.features, partner_sharing: false };
	session.me = null;
	m(listPartnerContacts).mockResolvedValue([]);
	m(resolveUser).mockResolvedValue(null);
	// `clearAllMocks` keeps a queued `…Once` answer that a failing test never
	// used up, and the next test to share would get it in place of its own:
	// one regression then reads as two. Every test that grants or changes a
	// role sets its own answer, so starting each from none loses nothing.
	m(createGrant).mockReset();
	m(updateGrantRole).mockReset();
});

// ── Drive policy applied to the link form ──────────────────────────────
//
// The server REFUSES an over-cap or password-less link rather than
// clamping it, on the grounds that the dialog shows the limit first.
// These pin that half of the bargain: without them the user meets the
// policy as a 405 after committing, which is the worst of both designs.

/** Ancestor chain that resolves the item to drive `d1`. */
const chainOnDrive = {
	ancestors: [{ id: 'fold1', name: 'Sub', parent_id: null, drive_id: 'd1' }],
	access_source: { kind: 'drive', drive: { id: 'd1', name: 'Team', kind: 'shared' } },
	effective_grants: [],
	effective_links: []
};

async function openLinkTabOnDrive(policies: Record<string, unknown>) {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainOnDrive);
	drivesStore.drives = [{ id: 'd1', policies }];
	render(ShareDialog, { props: { open: true, item: folderItem } });
	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));
}

it('blocks link creation when the drive forbids public links', async () => {
	await openLinkTabOnDrive({ forbid_public_links: true });

	const msg = await screen.findByTestId('share-dialog-policy-block');
	expect(msg.textContent).toContain('does not allow public links');
	expect((screen.getByTestId('share-dialog-create-btn') as HTMLButtonElement).disabled).toBe(true);
});

it('requires a password before allowing creation when the policy says so', async () => {
	await openLinkTabOnDrive({ require_public_link_password: true });

	const btn = () => screen.getByTestId('share-dialog-create-btn') as HTMLButtonElement;
	await waitFor(() => expect(btn().disabled).toBe(true));
	expect(screen.getByTestId('share-dialog-policy-block').textContent).toContain(
		'requires a password'
	);

	await fireEvent.input(screen.getByTestId('share-dialog-link-password-input'), {
		target: { value: 'hunter2' }
	});

	// Typing a password clears the block — the limit was stated up front
	// rather than surfacing as a refusal after submit.
	await waitFor(() => expect(btn().disabled).toBe(false));
	expect(screen.queryByTestId('share-dialog-policy-block')).toBeNull();
});

it('caps the expiry picker and refuses a date beyond it', async () => {
	await openLinkTabOnDrive({ max_public_link_days: 7 });

	const input = (await screen.findByTestId('share-dialog-link-expires-input')) as HTMLInputElement;
	// The cap is on the native picker, so it is visible in the calendar
	// rather than discovered by being rejected.
	expect(input.max).toMatch(/^\d{4}-\d{2}-\d{2}$/);

	const btn = () => screen.getByTestId('share-dialog-create-btn') as HTMLButtonElement;
	// No expiry at all is over the cap: a link that never expires is the
	// laxest value there is, not an exemption. Same rule as the server.
	await waitFor(() => expect(btn().disabled).toBe(true));

	await fireEvent.change(input, { target: { value: '2099-01-01' } });
	await waitFor(() =>
		expect(screen.getByTestId('share-dialog-policy-block').textContent).toContain(
			'caps public links'
		)
	);
	expect(btn().disabled).toBe(true);
});

it('leaves the form alone when the drive has no link policy', async () => {
	await openLinkTabOnDrive({});

	// The negative control: without it, every assertion above would pass
	// on a dialog that simply always blocks.
	await waitFor(() =>
		expect((screen.getByTestId('share-dialog-create-btn') as HTMLButtonElement).disabled).toBe(
			false
		)
	);
	expect(screen.queryByTestId('share-dialog-policy-block')).toBeNull();
});

it('loads grants and shares when opened', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog');
	await waitFor(() => expect(fetchGrantsForResource).toHaveBeenCalledWith('file', 'f1'));
	await waitFor(() => expect(listSharesForItem).toHaveBeenCalledWith('f1', 'file'));
});

it('switches to the link tab and creates a public link', async () => {
	m(createShare).mockResolvedValue({ id: 's1', token: 'abc', has_password: false });
	render(ShareDialog, { props: { open: true, item } });
	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));
	await fireEvent.input(screen.getByTestId('share-dialog-link-name-input'), {
		target: { value: 'My link' }
	});
	await fireEvent.click(screen.getByTestId('share-dialog-create-btn'));
	await waitFor(() =>
		expect(createShare).toHaveBeenCalledWith(
			expect.objectContaining({ itemId: 'f1', itemName: 'My link', itemType: 'file' })
		)
	);
});

it('does not load when closed', () => {
	render(ShareDialog, { props: { open: false, item } });
	expect(fetchGrantsForResource).not.toHaveBeenCalled();
});

// ── Reveal-on-pick add form ───────────────────────────────────────────
//
// The add form used to show four controls at all times, three of which did
// nothing until a recipient was chosen: the role was a choice about nobody
// and [Add] was greyed. Worse, they crowded the ONE field that holds free
// text down to a few characters at dialog width. Role, expiry and [Add] now
// appear on selection.
//
// Pinned because this is behaviour, not styling: the controls' presence is
// conditional, and a refactor that reinstates them unconditionally brings
// the cramped field back with it.

/**
 * Search, then queue one result — the commit controls appear with the first
 * pick. Takes the subject so a test can queue several.
 */
async function pickRecipient(id = 'u1', label = 'Alice', type = 'user') {
	m(searchRecipients).mockResolvedValue([{ type, id, label }]);
	await fireEvent.input(screen.getByTestId('share-dialog-search-input'), {
		target: { value: label.slice(0, 3) }
	});
	await fireEvent.click(
		await screen.findByTestId(`share-dialog-result-${type}-${id}`, undefined, { timeout: 2_000 })
	);
}

it('shows only the name field until a recipient is picked', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');

	// Nothing to commit, so nothing to commit WITH.
	expect(screen.queryByTestId('share-dialog-add-btn')).toBeNull();
	expect(screen.queryByTestId('share-dialog-role-viewer-btn')).toBeNull();

	await pickRecipient();

	expect(await screen.findByTestId('share-dialog-add-btn')).toBeTruthy();
	expect(screen.getByTestId('share-dialog-role-viewer-btn')).toBeTruthy();
});

// Emptying the queue must put the form back, or the dialog keeps a commit
// bar for recipients that are no longer there.
it('folds the commit controls away again when the queue is emptied', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient();
	await screen.findByTestId('share-dialog-add-btn');

	await fireEvent.click(screen.getByTestId('share-dialog-unpick-user-u1'));

	await waitFor(() => expect(screen.queryByTestId('share-dialog-add-btn')).toBeNull());
	expect(screen.queryByTestId('share-dialog-role-viewer-btn')).toBeNull();
});

// ── Queueing several recipients ───────────────────────────────────────
//
// Picking a name used to REPLACE the search box with the chosen chip, so the
// second name could not be typed until the first had been granted: a round
// trip, a role press and an [Add] per person. The field now stays and picks
// accumulate, which is the whole point of the change — pinned at the
// behaviour, not the layout.
it('queues several recipients and keeps the field for the next one', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');

	await pickRecipient('u1', 'Alice');
	await pickRecipient('g1', 'Team', 'group');

	// Both still queued, and the field survived both picks.
	expect(screen.getByTestId('share-dialog-pick-user-u1')).toBeTruthy();
	expect(screen.getByTestId('share-dialog-pick-group-g1')).toBeTruthy();
	expect(screen.getByTestId('share-dialog-search-input')).toBeTruthy();
	// The count is in the label, or [Add] over five chips reads as "add the
	// one I just typed".
	expect(screen.getByTestId('share-dialog-add-btn').textContent).toContain('2');
});

// Focus, because adding people is a typing job: the click that queues a name
// lands on a result row that is then removed, so without this the caret is
// nowhere and the next name needs a mouse trip back to the field.
it('hands focus back to the field after a pick', async () => {
	render(ShareDialog, { props: { open: true, item } });
	const input = await screen.findByTestId('share-dialog-search-input');

	await pickRecipient();

	expect(document.activeElement).toBe(input);
});

// One [Add] grants the whole queue, at the one role chosen above it.
it('grants every queued recipient in one press', async () => {
	m(createGrant).mockResolvedValue({ notification: { outcomes: [] } });
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient('u1', 'Alice');
	await pickRecipient('g1', 'Team', 'group');

	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() => expect(createGrant).toHaveBeenCalledTimes(2));
	expect(m(createGrant).mock.calls[0][0]).toEqual({ type: 'user', id: 'u1' });
	expect(m(createGrant).mock.calls[1][0]).toEqual({ type: 'group', id: 'g1' });
	// Granted ones leave the queue, so a second press cannot re-grant them.
	await waitFor(() => expect(screen.queryByTestId('share-dialog-pick-user-u1')).toBeNull());
});

// A partial success must not read as a success. The refused recipient STAYS
// queued (one press retries, and nobody who succeeded is granted twice) and
// the server's own reason renders inline — this is the case a `Promise.all`
// plus a single catch would turn into "something went wrong, state unknown".
it('keeps only the refused recipient queued when one grant fails', async () => {
	m(createGrant)
		.mockRejectedValueOnce(new Error('policy forbids this'))
		.mockResolvedValueOnce({ notification: { outcomes: [] } });
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient('u1', 'Alice');
	await pickRecipient('g1', 'Team', 'group');

	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	// The inline error needs its own wait: the queue is trimmed BEFORE the
	// refusal is rethrown (the grants reload sits between them), so a bare
	// read here passes the chip assertions and races the alert.
	await waitFor(() =>
		expect(screen.getByRole('alert').textContent).toContain('policy forbids this')
	);
	// The one that failed is still there; the one that worked is gone.
	expect(screen.getByTestId('share-dialog-pick-user-u1')).toBeTruthy();
	expect(screen.queryByTestId('share-dialog-pick-group-g1')).toBeNull();
});

// Already queued means already offered: the search must not list a name that
// is sitting in a chip right above the field, or a second press looks like it
// did nothing. Same filter as the one that hides direct members.
it('stops offering a recipient that is already queued', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient();

	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Alice' }]);
	await fireEvent.input(screen.getByTestId('share-dialog-search-input'), {
		target: { value: 'ali' }
	});

	await waitFor(() => expect(searchRecipients).toHaveBeenCalledTimes(2));
	expect(screen.queryByTestId('share-dialog-result-user-u1')).toBeNull();
});

// The role picker replaced a `<select>` that no test drove. This is the pin
// that says the three segments are wired to the grant, and that the one you
// pressed is the role that gets written — not the default the form opened on.
it('grants the role chosen in the segmented picker', async () => {
	m(createGrant).mockResolvedValue({ notification: { outcomes: [] } });
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient();

	await fireEvent.click(await screen.findByTestId('share-dialog-role-editor-btn'));
	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(createGrant).toHaveBeenCalledWith(
			{ type: 'user', id: 'u1' },
			{ type: 'file', id: 'f1' },
			'editor',
			null
		)
	);
});

// The picker is a radiogroup, so exactly one segment reports itself checked —
// the state a screen reader announces and the only thing distinguishing the
// three buttons to a non-visual caller.
it('marks one role segment as checked at a time', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient();

	const viewer = await screen.findByTestId('share-dialog-role-viewer-btn');
	const editor = screen.getByTestId('share-dialog-role-editor-btn');
	expect(viewer.getAttribute('aria-checked')).toBe('true');

	await fireEvent.click(editor);

	await waitFor(() => expect(editor.getAttribute('aria-checked')).toBe('true'));
	expect(viewer.getAttribute('aria-checked')).toBe('false');
});

// ── Searching for someone who already has inherited access ────────────
//
// THE bug (Ed, 2026-11-14): a user who already appears in the dialog could
// not be found by the search — and the common reason they appear is
// INHERITED access from a parent folder. So there was no way to give them a
// grant on THIS resource, which is exactly what you want before the file
// moves out from under that parent, or when they need a different role here.
//
// The filter now drops only DIRECT members. An inherited row is a statement
// about an ancestor; it says nothing about this resource's own grants, which
// is also how the server reads it (`is_shared` counts `role_grants` on this
// row alone).
it('offers a recipient whose only access is inherited, and says where from', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	// `team-a` is the group that holds the INHERITED grant on `p1`.
	m(searchRecipients).mockResolvedValue([{ type: 'group', id: 'team-a', label: 'Team A' }]);
	render(ShareDialog, { props: { open: true, item: folderItem } });
	await screen.findByTestId('share-dialog-member-source-group-team-a');

	await fireEvent.input(screen.getByTestId('share-dialog-search-input'), {
		target: { value: 'team' }
	});

	// Offered at all — this is the assertion that was false before.
	const hit = await screen.findByTestId('share-dialog-result-group-team-a', undefined, {
		timeout: 2_000
	});
	// …and labelled, so it does not read as a duplicate of the row above.
	// `Projects` is the ancestor the grant sits on in `chainWithInherited`.
	expect(hit.textContent).toContain('Projects');
});

// The other half: a DIRECT member must still be filtered out. Offering them
// again would invite a duplicate grant the server refuses, and the row to
// change their role is already on screen.
it('still hides a recipient who holds a direct grant', async () => {
	m(fetchGrantsForResource).mockResolvedValue([
		{ id: 'g1', subject: { type: 'group', id: 'team-a' }, role: 'editor' }
	]);
	m(searchRecipients).mockResolvedValue([{ type: 'group', id: 'team-a', label: 'Team A' }]);
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-member-role-group-team-a');

	await fireEvent.input(screen.getByTestId('share-dialog-search-input'), {
		target: { value: 'team' }
	});

	await waitFor(() => expect(searchRecipients).toHaveBeenCalled());
	expect(screen.queryByTestId('share-dialog-result-group-team-a')).toBeNull();
});

// ── The shared chip on every list ──────────────────────────────────────
//
// THE bug: sharing a resource and unsharing it both left the row's chip
// unchanged until the page was refreshed. The only signal was an
// `onshared` prop that fired on CREATION and was wired by `/files` alone,
// so `/favorites` (where Ed hit it), `/recent`, `/search`,
// `/shared-with-me` and `/changes` painted a stale chip in both
// directions. Every mutation now broadcasts the resource's new shared
// state and each listing patches its own row.
//
// These pin the EMITTER, which is where the bug was. The listener half is
// pinned in `listActions.test.ts` (`applyRowFlags`) and on the pages.
//
// The asserted value is the server's own predicate — `is_shared` is
// `EXISTS (SELECT 1 FROM storage.role_grants WHERE resource_id = <this>)` —
// so these also pin the two readings that would contradict the next
// reload: an inherited grant must NOT count, and a public link MUST.

/** Collect every `is_shared` announcement made during one act. */
function watchSharedFlags(): { seen: (boolean | undefined)[]; stop: () => void } {
	const seen: (boolean | undefined)[] = [];
	const handler = (e: Event) => {
		const d = (e as CustomEvent<{ id: string; is_shared?: boolean }>).detail;
		if (d?.id === 'f1' || d?.id === 'fold1') seen.push(d.is_shared);
	};
	window.addEventListener('oxicloud:row-flags-changed', handler);
	return { seen, stop: () => window.removeEventListener('oxicloud:row-flags-changed', handler) };
}

it('announces the resource as shared once a public link exists', async () => {
	m(createShare).mockResolvedValue({ id: 's1', token: 'abc', has_password: false });
	// The reload after the write is what the announcement reads, so the
	// second answer is the one that matters.
	m(listSharesForItem)
		.mockResolvedValueOnce([])
		.mockResolvedValueOnce([{ id: 's1' }]);
	const w = watchSharedFlags();
	render(ShareDialog, { props: { open: true, item } });
	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));

	await fireEvent.click(screen.getByTestId('share-dialog-create-btn'));

	await waitFor(() => expect(w.seen).toContain(true));
	w.stop();
});

it('announces the resource as unshared when its last link goes', async () => {
	m(listSharesForItem).mockResolvedValue([{ id: 's1', token: 'abc', has_password: false }]);
	const w = watchSharedFlags();
	render(ShareDialog, { props: { open: true, item } });
	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));

	await fireEvent.click(await screen.findByTestId('share-dialog-link-delete-btn-s1'));

	await waitFor(() => expect(w.seen).toContain(false));
	w.stop();
});

// Removing a DIRECT member while a link survives must keep the chip lit —
// the flag is "is anything granted on this row", not "did I just revoke
// something". Counting the revocation instead of re-reading the lists
// would clear a chip the server still paints.
it('keeps the resource shared when a member goes but a link remains', async () => {
	m(fetchGrantsForResource)
		.mockResolvedValueOnce([{ id: 'g1', subject: { type: 'group', id: 'team-a' }, role: 'editor' }])
		.mockResolvedValueOnce([]);
	m(listSharesForItem).mockResolvedValue([{ id: 's1', token: 'abc', has_password: false }]);
	const w = watchSharedFlags();
	render(ShareDialog, { props: { open: true, item } });

	await fireEvent.click(await screen.findByTestId('share-dialog-member-remove-group-team-a'));

	await waitFor(() => expect(w.seen.length).toBeGreaterThan(0));
	expect(w.seen).not.toContain(false);
	w.stop();
});

// An INHERITED grant is on an ancestor, so the server computes `is_shared`
// as false for this row. Announcing true here would light a chip that the
// next listing fetch puts out — a flicker that reads as a lost share.
it('calls a resource unshared once only inherited access is left', async () => {
	// `fold1` has one DIRECT member plus the inherited group from `p1`.
	// Revoking the direct one leaves an inherited row still on screen —
	// and the chip must go out anyway, because the surviving grant sits on
	// the ancestor and the server's `is_shared` is per row.
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	m(fetchGrantsForResource)
		.mockResolvedValueOnce([
			{ id: 'g-direct', subject: { type: 'group', id: 'direct-team' }, role: 'editor' }
		])
		.mockResolvedValueOnce([]);
	m(listSharesForItem).mockResolvedValue([]);
	const w = watchSharedFlags();
	render(ShareDialog, { props: { open: true, item: folderItem } });

	await fireEvent.click(await screen.findByTestId('share-dialog-member-remove-group-direct-team'));

	await waitFor(() => expect(w.seen).toContain(false));
	// The inherited row is still listed — this is the state that must not
	// be read as "shared".
	expect(screen.getByTestId('share-dialog-member-source-group-team-a')).toBeTruthy();
	w.stop();
});

// ── Inherited access ───────────────────────────────────────────────────
//
// Access mostly arrives by cascade, so a dialog that lists only direct
// grants answers "who can reach this?" wrongly — it can show an empty
// list for a folder half the company can open.

it('lists a grant inherited from an ancestor, read-only, with its source', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	render(ShareDialog, { props: { open: true, item: folderItem } });

	// Present, and labelled with the folder the grant actually sits on.
	// Plain `textContent` rather than jest-dom's `toHaveTextContent`: the
	// matchers load at runtime via vitest-setup, but no other test in this
	// codebase uses them and their types are not wired into svelte-check,
	// so asserting with them fails `npm run check` while passing vitest.
	const source = await screen.findByTestId('share-dialog-member-source-group-team-a');
	expect(source.textContent).toContain('Projects');

	// …and NOT editable here. The grant belongs to another folder, so a
	// role change or revoke from this dialog would silently mutate a
	// different folder's sharing. This assertion is the guard against
	// that: it fails the moment the controls leak into an inherited row.
	expect(screen.queryByTestId('share-dialog-member-role-group-team-a')).toBeNull();
	expect(screen.queryByTestId('share-dialog-member-remove-group-team-a')).toBeNull();
});

it('re-points the dialog when an inherited source is clicked', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	const onretarget = vi.fn();
	render(ShareDialog, { props: { open: true, item: folderItem, onretarget } });

	await fireEvent.click(await screen.findByTestId('share-dialog-member-source-group-team-a'));

	// Without this the chip would navigate /files → /files, which is the
	// same route: nothing remounts, and the dialog sits there still
	// showing the folder the user just left — grant still greyed.
	expect(onretarget).toHaveBeenCalledWith({ id: 'p1', name: 'Projects', kind: 'folder' });
});

it('counts inherited access in the tab badges', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	render(ShareDialog, { props: { open: true, item: folderItem } });

	// Both are inherited and neither is direct, so a badge counting only
	// direct grants would read (0) beside a folder two parties can reach.
	await waitFor(() =>
		expect(screen.getByTestId('share-dialog-people-tab').textContent).toContain('1')
	);
	expect(screen.getByTestId('share-dialog-link-tab').textContent).toContain('1');
});

it('lists a public link inherited from an ancestor', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithInherited);
	render(ShareDialog, { props: { open: true, item: folderItem } });

	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));

	// The link's own name, not just "a parent is shared" — that name is
	// why the backend joins `storage.shares`; the token grant alone
	// carries nothing displayable.
	expect(await screen.findByText('Team link')).not.toBeNull();
	expect(screen.getByTestId('share-dialog-inherited-link-source-lg1').textContent).toContain(
		'Projects'
	);
});

it('points a drive-inherited grant at the drive config page', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithDriveInherited);
	const onretarget = vi.fn();
	render(ShareDialog, { props: { open: true, item: folderItem, onretarget } });

	const source = await screen.findByTestId('share-dialog-member-source-group-team-a');
	expect(source.getAttribute('href')).toContain('/config/drive/d1');
	expect(source.textContent).toContain('Marketing');

	// Navigation only. Re-pointing THIS dialog at a drive would offer
	// folder controls for a resource that has none — drive grants use a
	// narrower role ladder and support no public links, which is why the
	// config page runs the dialog with allowLinks=false.
	await fireEvent.click(source);
	expect(onretarget).not.toHaveBeenCalled();
});

it('points a drive-inherited public link at the drive config page', async () => {
	m(getFolderAncestorsWithGrants).mockResolvedValue(chainWithDriveInherited);
	render(ShareDialog, { props: { open: true, item: folderItem } });

	await fireEvent.click(await screen.findByTestId('share-dialog-link-tab'));

	const source = await screen.findByTestId('share-dialog-inherited-link-source-lg-drive');
	expect(source.getAttribute('href')).toContain('/config/drive/d1');
	// Before this the row was flat text — visible, but a dead end.
	expect(source.tagName).toBe('A');
});

it('walks from the parent folder when sharing a file', async () => {
	const { getFile } = await import('$lib/api/endpoints/files');
	m(getFile).mockResolvedValue({ id: 'f1', folder_id: 'parent-of-f1' });
	render(ShareDialog, { props: { open: true, item } });

	// A file has no ancestors of its own — the climb starts one level up.
	// Its own grants come from `fetchGrantsForResource`, so everything the
	// walk returns is inherited and none of it is filtered out.
	await waitFor(() => expect(getFolderAncestorsWithGrants).toHaveBeenCalledWith('parent-of-f1'));
});

// A calendar is shared by grants alone: it has no public links and no
// folder ancestry, so the dialog must not ask the file-only endpoints.
const calendarItem = { id: 'cal1', name: 'Tábor', kind: 'calendar' as const };

it('loads a calendar by its grants only', async () => {
	render(ShareDialog, { props: { open: true, item: calendarItem, allowLinks: false } });
	await screen.findByTestId('share-dialog-search-input');
	await waitFor(() => expect(fetchGrantsForResource).toHaveBeenCalledWith('calendar', 'cal1'));
	expect(listSharesForItem).not.toHaveBeenCalled();
	expect(getFolderAncestorsWithGrants).not.toHaveBeenCalled();
	expect(screen.queryByTestId('share-dialog-link-tab')).toBeNull();
});

it('grants a calendar with the chosen role', async () => {
	m(createGrant).mockResolvedValue({ notification: { outcomes: [] } });
	render(ShareDialog, { props: { open: true, item: calendarItem, allowLinks: false } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient('g1', 'Vedouci', 'group');

	await fireEvent.click(await screen.findByTestId('share-dialog-role-editor-btn'));
	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(createGrant).toHaveBeenCalledWith(
			{ type: 'group', id: 'g1' },
			{ type: 'calendar', id: 'cal1' },
			'editor',
			null
		)
	);
});

// ── Secure view (view-only, watermarked) ───────────────────────────────
//
// The role is offered only where the server would accept it: a file or a
// folder, while the organization has secure view on. Elsewhere the server
// answers 409 (switch off) or 400 (drive, calendar), so offering it would be
// a choice that can only fail.

it('offers "Secure view" on a file while the organization has it on', async () => {
	m(fetchSecureViewStatus).mockResolvedValue(true);
	m(createGrant).mockResolvedValue({ notification: { outcomes: [] } });
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await waitFor(() => expect(fetchSecureViewStatus).toHaveBeenCalled());
	await pickRecipient();

	await fireEvent.click(await screen.findByTestId('share-dialog-role-secure_viewer-btn'));
	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(createGrant).toHaveBeenCalledWith(
			{ type: 'user', id: 'u1' },
			{ type: 'file', id: 'f1' },
			'secure_viewer',
			null
		)
	);
});

it('does not offer it while the organization has it off', async () => {
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await pickRecipient();

	await screen.findByTestId('share-dialog-role-viewer-btn');
	expect(screen.queryByTestId('share-dialog-role-secure_viewer-btn')).toBeNull();
});

it('does not offer it on a calendar even while it is on', async () => {
	m(fetchSecureViewStatus).mockResolvedValue(true);
	render(ShareDialog, { props: { open: true, item: calendarItem, allowLinks: false } });
	await screen.findByTestId('share-dialog-search-input');
	await waitFor(() => expect(fetchSecureViewStatus).toHaveBeenCalled());
	await pickRecipient('g1', 'Vedouci', 'group');

	await screen.findByTestId('share-dialog-role-viewer-btn');
	expect(screen.queryByTestId('share-dialog-role-secure_viewer-btn')).toBeNull();
});

// Pin: a member who already holds the role must be shown as holding it,
// even with the switch off. Before, the row collapsed it to "Can view" —
// a role that downloads — and saving any change from that row would have
// widened them for real.
it('shows an existing secure viewer as one, with the switch off', async () => {
	m(fetchGrantsForResource).mockResolvedValue([
		{ id: 'g1', subject: { type: 'group', id: 'team-a' }, role: 'secure_viewer' }
	]);
	render(ShareDialog, { props: { open: true, item } });

	const select = (await screen.findByTestId(
		'share-dialog-member-role-group-team-a'
	)) as HTMLSelectElement;
	expect(select.value).toBe('secure_viewer');
	expect([...select.options].map((o) => o.value)).toContain('secure_viewer');
	expect(screen.getAllByText('Secure view').length).toBeGreaterThan(0);
});

// ── Sharing with a contact at a partner organization ───────────────────
//
// Where the operator switched partner sharing on, the picker also offers the
// caller's contacts at partner organizations, and a contact is shared with
// through the dialog's ordinary path: their id is a user subject and
// `createGrant` writes the grant. What is pinned here is everything the
// dialog adds around that path, because each piece fails quietly: a group
// that shows where the feature is off, a role the server refuses, a toast
// that claims an email nobody sent.
//
// The stores are real (`serverConfig`, `session`); only the request is
// mocked. Made-up people at made-up organizations.

function contact(over: Partial<PartnerContactDto> = {}): PartnerContactDto {
	return {
		id: 'c-ada',
		name: 'Ada Lindqvist',
		email: 'ada@aurora.example',
		partner_id: 'p-aurora',
		partner_host: 'cloud.aurora.example',
		partner_name: 'Aurora GmbH',
		usable: true,
		created_at: '2026-12-01T09:00:00Z',
		...over
	};
}
const ada = contact();
const bo = contact({
	id: 'c-bo',
	name: 'Bo Tanaka',
	email: 'bo@borealis.example',
	partner_id: 'p-borealis',
	partner_host: 'files.borealis.example',
	partner_name: 'Borealis Ltd'
});
/** Ada's access as the grants endpoint reports it: a user grant that says
 *  its subject is a person at a partner organization. */
const adaGrant = {
	id: 'g-ada',
	subject: { type: 'user', id: 'c-ada' },
	role: 'viewer',
	is_partner: true
};

function switchPartnerSharingOn() {
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
}

/** Open the dialog with partner sharing on and these contacts loaded. */
async function openWithContacts(
	contacts: PartnerContactDto[] = [ada, bo],
	target: { id: string; name: string; kind: 'file' | 'folder' } = item
) {
	switchPartnerSharingOn();
	m(listPartnerContacts).mockResolvedValue(contacts);
	// Earlier tests leave their own directory answer behind (`clearAllMocks`
	// keeps implementations); these start from a directory that finds nobody.
	m(searchRecipients).mockResolvedValue([]);
	const view = render(ShareDialog, { props: { open: true, item: target } });
	await screen.findByTestId('share-dialog-search-input');
	await waitFor(() => expect(listPartnerContacts).toHaveBeenCalled());
	return view;
}

async function typeQuery(text: string) {
	await fireEvent.input(screen.getByTestId('share-dialog-search-input'), {
		target: { value: text }
	});
}

function findContactRow(id: string) {
	return screen.findByTestId(`share-dialog-partner-result-${id}`, undefined, { timeout: 2_000 });
}

/** Search for a contact and queue them. */
async function pickContact(typed: string, id: string) {
	m(searchRecipients).mockResolvedValue([]);
	await typeQuery(typed);
	await fireEvent.click(await findContactRow(id));
}

function optionValues(select: HTMLElement): string[] {
	return [...(select as HTMLSelectElement).options].map((o) => o.value);
}

// THE pin for "off means absent". Partner sharing is off unless the operator
// turned it on, and then every partner route answers 404: a dialog that asked
// anyway would log a failed request on every share, and one that drew the
// group would offer people the server refuses. The contact list is stubbed
// with a match on purpose, so this fails on the GATE and not on an empty
// list; the colleague arriving proves the search ran to its end.
it('asks for no contacts and offers none while partner sharing is off', async () => {
	m(listPartnerContacts).mockResolvedValue([ada]);
	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Adam' }]);
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');

	await typeQuery('ada');

	await screen.findByTestId('share-dialog-result-user-u1', undefined, { timeout: 2_000 });
	expect(listPartnerContacts).not.toHaveBeenCalled();
	expect(screen.queryByTestId('share-dialog-partner-group')).toBeNull();
	expect(screen.queryByTestId('share-dialog-partner-result-c-ada')).toBeNull();
	expect(screen.queryByTestId('share-dialog-partner-manage-link')).toBeNull();
});

// A guest is refused by every partner route (403), feature on or not. Asking
// on their behalf would be a refused request per opening, and a group in
// their picker would be contacts they can never have.
it('asks for no contacts on behalf of an external user', async () => {
	switchPartnerSharingOn();
	session.me = { full: { user: { id: 'guest-1', is_external: true } } } as never;
	m(listPartnerContacts).mockResolvedValue([ada]);
	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Adam' }]);
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');

	await typeQuery('ada');

	await screen.findByTestId('share-dialog-result-user-u1', undefined, { timeout: 2_000 });
	expect(listPartnerContacts).not.toHaveBeenCalled();
	expect(screen.queryByTestId('share-dialog-partner-group')).toBeNull();
});

// Only a file or a folder can be shared with a partner; the server answers
// 403 for a drive. The same dialog manages drive members, so without this
// gate a contact would be offered as a drive member and refused on [Add].
it('offers no contacts when the thing being shared is a drive', async () => {
	switchPartnerSharingOn();
	m(listPartnerContacts).mockResolvedValue([ada]);
	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Adam' }]);
	render(ShareDialog, {
		props: {
			open: true,
			item: { id: 'd1', name: 'Team', kind: 'drive' as const },
			allowLinks: false
		}
	});
	await screen.findByTestId('share-dialog-search-input');

	await typeQuery('ada');

	await screen.findByTestId('share-dialog-result-user-u1', undefined, { timeout: 2_000 });
	expect(listPartnerContacts).not.toHaveBeenCalled();
	expect(screen.queryByTestId('share-dialog-partner-group')).toBeNull();
});

// The contacts are an addition to this dialog. If their request fails (the
// switch went off under an open tab, the network dropped) the dialog must
// still open, list who has access and find colleagues: no toast, no group.
it('still opens and searches when the contacts cannot be loaded', async () => {
	switchPartnerSharingOn();
	m(listPartnerContacts).mockRejectedValue(new Error('Not found'));
	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Adam' }]);
	render(ShareDialog, { props: { open: true, item } });
	await screen.findByTestId('share-dialog-search-input');
	await waitFor(() => expect(listPartnerContacts).toHaveBeenCalled());

	await typeQuery('ada');

	await screen.findByTestId('share-dialog-result-user-u1', undefined, { timeout: 2_000 });
	expect(screen.queryByTestId('share-dialog-partner-group')).toBeNull();
	expect(fetchGrantsForResource).toHaveBeenCalledWith('file', 'f1');
	expect(errorToast).not.toHaveBeenCalled();
});

// The contact list belongs to the person, not to the item. Clicking through
// to the folder an inherited grant lives on re-points the dialog without
// closing it; loading the contacts again each time would be a request per
// click for a list that cannot have changed.
it('loads the contacts once for an opening, however often it is re-pointed', async () => {
	const view = await openWithContacts([ada], folderItem);

	await view.rerender({ item: { id: 'fold2', name: 'Other', kind: 'folder' as const } });

	await waitFor(() => expect(fetchGrantsForResource).toHaveBeenCalledWith('folder', 'fold2'));
	expect(listPartnerContacts).toHaveBeenCalledTimes(1);
});

// A contact is found by their organization as well as by their name (here in
// another letter case), and is set apart from colleagues: own group, the
// organization beside the name, the "Partner" mark. Without the mark a person
// outside the organization is one more name in a list read at typing speed.
it('offers a contact found by their organization, in a group of their own', async () => {
	await openWithContacts();

	await typeQuery('AURORA');

	const row = await findContactRow('c-ada');
	expect(screen.getByTestId('share-dialog-partner-group').textContent).toContain(
		'Partner contacts'
	);
	expect(row.textContent).toContain('Ada Lindqvist');
	expect(row.textContent).toContain('Aurora GmbH');
	expect(row.querySelector('.partner-badge')?.textContent).toBe('Partner');
	// Bo is at Borealis: the query is a filter, not a switch that lists everyone.
	expect(screen.queryByTestId('share-dialog-partner-result-c-bo')).toBeNull();
	// The way to the page where contacts are invited and removed.
	expect(screen.getByTestId('share-dialog-partner-manage-link').getAttribute('href')).toContain(
		'/partners'
	);
});

// While a partner is paused the server refuses every share with its people.
// Their contacts stay listed (hidden, they would look deleted) but cannot be
// queued, and the row says why. A pickable row here would end in a refusal
// after [Add], for a reason the dialog knew all along.
it('lists a paused partner’s contact, disabled, and does not queue it', async () => {
	await openWithContacts([contact({ ...bo, usable: false })]);

	await typeQuery('bo');

	const row = (await findContactRow('c-bo')) as HTMLButtonElement;
	expect(row.disabled).toBe(true);
	expect(row.textContent).toContain('Borealis Ltd');
	expect(row.textContent).toContain('Sharing with this person is paused');

	await fireEvent.click(row);

	expect(screen.queryByTestId('share-dialog-selected')).toBeNull();
	expect(screen.queryByTestId('share-dialog-add-btn')).toBeNull();
});

// Someone who already has a grant here is not offered again, colleague or
// contact: the row to change their role is on screen, and a second pick would
// look like it did nothing. The partner group goes through the same filter
// as the directory's results; this pins that it was not left out of it.
it('does not offer a contact who already has access here', async () => {
	m(fetchGrantsForResource).mockResolvedValue([adaGrant]);
	await openWithContacts();
	await screen.findByTestId('share-dialog-member-partner-c-ada');
	m(searchRecipients).mockResolvedValue([{ type: 'user', id: 'u1', label: 'Adam' }]);

	await typeQuery('ada');

	await screen.findByTestId('share-dialog-result-user-u1', undefined, { timeout: 2_000 });
	expect(screen.queryByTestId('share-dialog-partner-result-c-ada')).toBeNull();
});

// THE path: a contact's id goes to `createGrant` as a user subject, exactly
// like a colleague's, and the server does the rest. Three things ride on it.
// The roles: the server refuses all but view and edit, so "Can manage" and
// "Secure view" (switched on here, so it WOULD be offered for a colleague)
// must not be choices. The message: it says where the person will find the
// item. And the email: this server sends them none, so the answer's mail
// outcome (planted here; the real server sends an empty list) must not become
// "1 notified by email".
it('shares with a contact as with anyone, at view or edit, and claims no email', async () => {
	m(fetchSecureViewStatus).mockResolvedValue(true);
	m(createGrant).mockResolvedValueOnce({
		grants: [],
		notification: { total_recipients: 1, outcomes: [{ kind: 'sent' }] }
	});
	await openWithContacts();
	await waitFor(() => expect(fetchSecureViewStatus).toHaveBeenCalled());
	await pickContact('lindq', 'c-ada');

	const editor = await screen.findByTestId('share-dialog-role-editor-btn');
	expect(screen.getByTestId('share-dialog-role-viewer-btn')).toBeTruthy();
	expect(screen.queryByTestId('share-dialog-role-owner-btn')).toBeNull();
	expect(screen.queryByTestId('share-dialog-role-commenter-btn')).toBeNull();
	expect(screen.queryByTestId('share-dialog-role-secure_viewer-btn')).toBeNull();
	// The queue marks them too: the last look before [Add].
	expect(
		screen.getByTestId('share-dialog-pick-user-c-ada').querySelector('.partner-badge')
	).not.toBeNull();

	await fireEvent.click(editor);
	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(createGrant).toHaveBeenCalledWith(
			{ type: 'user', id: 'c-ada' },
			{ type: 'file', id: 'f1' },
			'editor',
			null
		)
	);
	await waitFor(() =>
		expect(ui.notify).toHaveBeenCalledWith(
			'Shared. Ada Lindqvist will see it in their own cloud at Aurora GmbH.',
			'success'
		)
	);
	expect(ui.notify).toHaveBeenCalledTimes(1);
});

// One role serves the whole queue. A colleague queued at "Can manage" and a
// contact added after them would otherwise go out together at a role the
// server refuses for the contact, so half the queue fails for a reason that
// was knowable. The choice narrows for everyone, falls back to the safest
// role rather than keep one no longer on screen, and a line says why.
it('narrows the role for the whole queue once a contact joins it', async () => {
	m(createGrant).mockResolvedValue({ notification: { outcomes: [] } });
	await openWithContacts();
	await pickRecipient('u1', 'Alice');
	const manage = await screen.findByTestId('share-dialog-role-owner-btn');
	await fireEvent.click(manage);
	await waitFor(() => expect(manage.getAttribute('aria-checked')).toBe('true'));
	expect(screen.queryByTestId('share-dialog-partner-note')).toBeNull();

	await pickContact('lindq', 'c-ada');

	await waitFor(() => expect(screen.queryByTestId('share-dialog-role-owner-btn')).toBeNull());
	expect(screen.getByTestId('share-dialog-role-viewer-btn').getAttribute('aria-checked')).toBe(
		'true'
	);
	expect(screen.getByTestId('share-dialog-partner-note').textContent).toContain(
		'can only view or edit'
	);

	await fireEvent.click(screen.getByTestId('share-dialog-add-btn'));

	await waitFor(() => expect(createGrant).toHaveBeenCalledTimes(2));
	expect(m(createGrant).mock.calls.map((call) => call[2])).toEqual(['viewer', 'viewer']);
});

// A refusal for a contact ("that organization is switched off", "invite them
// first") is the server's own sentence and belongs where the dialog shows any
// refused grant: inline, under the queue. Nothing else may move: the contact
// stays queued for a retry and no success is announced.
//
// Typed as the server types it (403, AccessDenied). The app's general wording
// for that type is "You don't have permission to do that", which is false
// here (the person may share; the partner is switched off) and is what the
// dialog showed until the contact's refusal was kept as written.
it('shows a refusal for a contact in the server’s words and keeps them queued', async () => {
	m(createGrant).mockRejectedValueOnce(
		new ApiError(
			403,
			'Forbidden',
			'/api/grants',
			'AccessDenied',
			'Sharing with that organization is switched off at the moment.'
		)
	);
	await openWithContacts();
	await pickContact('lindq', 'c-ada');

	await fireEvent.click(await screen.findByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(screen.getByRole('alert').textContent?.trim()).toBe(
			'Sharing with that organization is switched off at the moment.'
		)
	);
	expect(screen.getByTestId('share-dialog-pick-user-c-ada')).toBeTruthy();
	expect(ui.notify).not.toHaveBeenCalled();
});

// The control for the pin above: a colleague's refusal is worded as it always
// was. Keeping the server's sentence is for partner contacts only, where the
// server writes it for the person; for everyone else the general wording
// stays, so this change cannot alter what the dialog says about a colleague.
it('words a refusal for a colleague as before', async () => {
	m(createGrant).mockRejectedValueOnce(
		new ApiError(403, 'Forbidden', '/api/grants', 'AccessDenied', 'role_grants: caller lacks Share')
	);
	await openWithContacts();
	await pickRecipient('u1', 'Alice');

	await fireEvent.click(await screen.findByTestId('share-dialog-add-btn'));

	await waitFor(() =>
		expect(screen.getByRole('alert').textContent?.trim()).toBe(
			"You don't have permission to do that."
		)
	);
});

// In the list of people with access, a person at a partner organization is
// marked, with the organization, offered view and edit only, and without
// "Notify by email" (this server has no mailbox for them). The colleague
// beside them is the control: they stay exactly as they were, with every role
// and the notify button.
it('marks a contact among the people with access and leaves the others as they were', async () => {
	m(fetchGrantsForResource).mockResolvedValue([
		adaGrant,
		{ id: 'g-col', subject: { type: 'user', id: 'u-colleague' }, role: 'viewer' }
	]);
	await openWithContacts();

	const name = await screen.findByTestId('share-dialog-member-partner-c-ada');
	const row = name.closest('li') as HTMLElement;
	await waitFor(() => expect(row.textContent).toContain('Aurora GmbH'));
	expect(row.textContent).toContain('Ada Lindqvist');
	expect(row.querySelector('.partner-badge')?.textContent).toBe('Partner');
	expect(optionValues(screen.getByTestId('share-dialog-member-role-user-c-ada'))).toEqual([
		'editor',
		'viewer'
	]);
	expect(screen.queryByTestId('share-dialog-member-notify-user-c-ada')).toBeNull();

	expect(screen.queryByTestId('share-dialog-member-partner-u-colleague')).toBeNull();
	expect(optionValues(screen.getByTestId('share-dialog-member-role-user-u-colleague'))).toContain(
		'owner'
	);
	expect(screen.getByTestId('share-dialog-member-notify-user-u-colleague')).toBeTruthy();
});

// Pin: a contact who was removed. The share stays, but the dialog knew a
// partner's person only by finding them among the contacts: the row turned
// into an ordinary guest's, named by a made-up address, with every role on
// offer (all but two refused) and "Notify by email" to that address. The
// grant's own `is_partner` decides now, for direct and for inherited access,
// and the name comes from the account behind the grant.
it('still marks someone whose contact was removed, direct or inherited', async () => {
	m(fetchGrantsForResource).mockResolvedValue([adaGrant]);
	m(getFolderAncestorsWithGrants).mockResolvedValue({
		...chainWithInherited,
		effective_grants: [
			{
				id: 'g-bo',
				subject: { type: 'user', id: 'c-bo' },
				role: 'viewer',
				resource: { type: 'folder', id: 'p1' },
				is_partner: true
			}
		],
		effective_links: []
	});
	m(resolveUser).mockImplementation(async (id: string) =>
		id === 'c-ada'
			? {
					id,
					name: 'Ada Lindqvist (cloud.aurora.example)',
					email: '',
					image: null,
					isExternal: true,
					isOnline: false,
					partner: { name: 'Ada Lindqvist', host: 'cloud.aurora.example' }
				}
			: null
	);
	await openWithContacts([], folderItem);

	const name = await screen.findByTestId('share-dialog-member-partner-c-ada');
	await waitFor(() => expect(name.textContent).toBe('Ada Lindqvist'));
	expect(screen.getByTestId('share-dialog-member-partner-c-ada-org').textContent).toBe(
		'cloud.aurora.example'
	);
	const row = name.closest('li') as HTMLElement;
	expect(row.querySelector('.partner-badge')?.textContent).toBe('Partner');
	expect(optionValues(screen.getByTestId('share-dialog-member-role-user-c-ada'))).toEqual([
		'editor',
		'viewer'
	]);
	expect(screen.queryByTestId('share-dialog-member-notify-user-c-ada')).toBeNull();

	// Shared by a colleague one folder up: no contact, no account to see.
	const inherited = screen.getByTestId('share-dialog-member-partner-c-bo');
	await waitFor(() => expect(inherited.textContent).toBe('Someone at a partner organization'));
	expect(inherited.closest('li')?.querySelector('.partner-badge')).not.toBeNull();
});

// Changing a contact's role and removing them are the ordinary calls with the
// ordinary subject: the server takes the share back from the partner itself.
// A separate path for contacts would be a second place for either to break.
it('changes and removes a contact’s access through the ordinary calls', async () => {
	m(fetchGrantsForResource).mockResolvedValue([adaGrant]);
	m(updateGrantRole).mockResolvedValue(undefined);
	m(revokeGrant).mockResolvedValue(undefined);
	await openWithContacts();
	await screen.findByTestId('share-dialog-member-partner-c-ada');

	await fireEvent.change(screen.getByTestId('share-dialog-member-role-user-c-ada'), {
		target: { value: 'editor' }
	});

	await waitFor(() =>
		expect(updateGrantRole).toHaveBeenCalledWith(
			{ type: 'user', id: 'c-ada' },
			{ type: 'file', id: 'f1' },
			'editor',
			null
		)
	);

	await fireEvent.click(await screen.findByTestId('share-dialog-member-remove-user-c-ada'));

	await waitFor(() => expect(revokeGrant).toHaveBeenCalledWith('g-ada'));
});

// A refused change on a contact's row is said out loud, in the server's own
// sentence. The server writes a contact's change of role the way it writes a
// new share and refuses it the same way (403, AccessDenied); through the
// general toast every such refusal read "You don't have permission to do
// that", which is false when the partner is merely switched off. The earlier
// pin rejected with a plain `Error` into a mocked `errorToast`, so it could
// not see which words reached the person.
it('reports a refused change on a contact’s row in the server’s words', async () => {
	m(fetchGrantsForResource).mockResolvedValue([adaGrant]);
	m(updateGrantRole).mockRejectedValueOnce(
		new ApiError(
			403,
			'Forbidden',
			'/api/grants/role',
			'AccessDenied',
			'Sharing with that organization is switched off at the moment.'
		)
	);
	await openWithContacts();
	await screen.findByTestId('share-dialog-member-partner-c-ada');

	await fireEvent.change(screen.getByTestId('share-dialog-member-role-user-c-ada'), {
		target: { value: 'editor' }
	});

	await waitFor(() =>
		expect(ui.notify).toHaveBeenCalledWith(
			'Sharing with that organization is switched off at the moment.',
			'error'
		)
	);
	expect(errorToast).not.toHaveBeenCalled();
});

// Pin: what a refused change leaves behind. The picker kept the role that was
// picked, so the list said "Can edit" of someone who still only views. And
// the refusal here is the one a role change can get since the server asks the
// drive's rules for it too (405): its sentence is shown as written.
it('puts the picker back to the role they have when a change is refused', async () => {
	m(fetchGrantsForResource).mockResolvedValue([adaGrant]);
	m(updateGrantRole).mockRejectedValueOnce(
		new ApiError(
			405,
			'Method Not Allowed',
			'/api/grants/role',
			'UnsupportedOperation',
			'This drive does not allow per-resource sharing.'
		)
	);
	await openWithContacts();
	const picker = (await screen.findByTestId(
		'share-dialog-member-role-user-c-ada'
	)) as HTMLSelectElement;

	await fireEvent.change(picker, { target: { value: 'editor' } });

	await waitFor(() =>
		expect(ui.notify).toHaveBeenCalledWith(
			'This drive does not allow per-resource sharing.',
			'error'
		)
	);
	await waitFor(() => expect(picker.value).toBe('viewer'));
});

// The control for the wording of those two: a refused change on a colleague's row goes
// through the general toast with the error as it came, exactly as before.
// Without it, the contact's wording could leak onto every row and print the
// server's internal reason for an ordinary refusal.
it('reports a refused change on a colleague’s row through the general toast', async () => {
	const refusal = new ApiError(
		403,
		'Forbidden',
		'/api/grants/role',
		'AccessDenied',
		'role_grants: caller lacks Share'
	);
	m(fetchGrantsForResource).mockResolvedValue([
		{ id: 'g-col', subject: { type: 'user', id: 'u-colleague' }, role: 'viewer' }
	]);
	m(updateGrantRole).mockRejectedValueOnce(refusal);
	await openWithContacts();

	await fireEvent.change(await screen.findByTestId('share-dialog-member-role-user-u-colleague'), {
		target: { value: 'editor' }
	});

	await waitFor(() => expect(errorToast).toHaveBeenCalledWith(refusal));
	expect(ui.notify).not.toHaveBeenCalled();
});

// Pin: what a refused end date leaves behind. The drive's rules now refuse a
// change of it too, and the date input kept the refused date, so the list showed an end
// date nobody had stored.
it('puts the end date back to the stored one when a change is refused', async () => {
	m(fetchGrantsForResource).mockResolvedValue([
		{
			id: 'g-dated',
			subject: { type: 'user', id: 'u-colleague' },
			role: 'viewer',
			expires_at: '2098-05-01T12:00:00Z'
		}
	]);
	const refusal = new ApiError(
		405,
		'Method Not Allowed',
		'/api/grants/role',
		'UnsupportedOperation',
		'This drive does not allow per-resource sharing.'
	);
	m(updateGrantRole).mockRejectedValueOnce(refusal);
	await openWithContacts();
	const row = (await screen.findByTestId('share-dialog-member-role-user-u-colleague'))
		.parentElement as HTMLElement;
	const date = row.querySelector('input[type="date"]') as HTMLInputElement;
	const stored = date.value;
	expect(stored).toMatch(/^2098-0[45]-\d\d$/);

	await fireEvent.change(date, { target: { value: '2099-12-31' } });

	await waitFor(() => expect(errorToast).toHaveBeenCalledWith(refusal));
	await waitFor(() => expect(date.value).toBe(stored));
});

// Should the directory ever return the account behind a contact, the person
// must not be listed twice, once as a colleague and once as a partner: the
// plain row would let them be picked with nothing saying who they are.
it('lists a contact once, as a partner, when the directory knows them too', async () => {
	await openWithContacts();
	m(searchRecipients).mockResolvedValue([
		{ type: 'user', id: 'c-ada', label: 'Ada Lindqvist' },
		{ type: 'user', id: 'u1', label: 'Adam' }
	]);

	await typeQuery('ada');

	await findContactRow('c-ada');
	expect(screen.getByTestId('share-dialog-result-user-u1')).toBeTruthy();
	expect(screen.queryByTestId('share-dialog-result-user-c-ada')).toBeNull();
});

// Pin: a contact's address typed in full. The directory does not own it, so
// the search adds its "Invite by email" row for it, and picking that row
// makes a GUEST ACCOUNT here for someone who is already a contact: a second
// account for one person, shared with by mail where their own organization
// should carry the share. The contact is the offer and the invitation is
// not, in whatever letter case the address was typed or pasted. The row is
// stubbed as the real search answers it (the address in lower case).
it('offers the contact, not "Invite by email", for a contact’s address typed in full', async () => {
	await openWithContacts();
	m(searchRecipients).mockResolvedValue([
		{ type: 'email', id: 'ada@aurora.example', label: 'ada@aurora.example' }
	]);

	await typeQuery('Ada@Aurora.Example');

	const row = await findContactRow('c-ada');
	expect(row.textContent).toContain('Ada Lindqvist');
	expect(screen.queryByTestId('share-dialog-result-email-ada@aurora.example')).toBeNull();
	expect(screen.queryByText('Invite by email')).toBeNull();
});

// The other half: only a contact's own address loses the invitation. Somebody
// else at the same organization is nobody's contact yet, and inviting them by
// email is exactly what the dialog did before partner sharing existed.
it('still offers "Invite by email" for an address that is no contact’s', async () => {
	await openWithContacts();
	m(searchRecipients).mockResolvedValue([
		{ type: 'email', id: 'new@aurora.example', label: 'new@aurora.example' }
	]);

	await typeQuery('new@aurora.example');

	const invite = await screen.findByTestId(
		'share-dialog-result-email-new@aurora.example',
		undefined,
		{ timeout: 2_000 }
	);
	expect(invite.textContent).toContain('Invite by email');
	expect(screen.queryByTestId('share-dialog-partner-group')).toBeNull();
});
