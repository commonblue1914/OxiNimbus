/**
 * Where `/shared-with-me` mounts "Shared by partner organizations", and
 * for whom. The card itself is pinned in `PartnerSharesPanel.test.ts`;
 * this file is about the page deciding whether it is there at all.
 */
import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';

const { pageState } = vi.hoisted(() => ({
	pageState: { page: { url: new URL('http://localhost/shared-with-me'), params: {} } }
}));
vi.mock('$app/state', () => pageState);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/endpoints/grants', () => ({ fetchSharedWithMe: vi.fn() }));
vi.mock('$lib/utils/ownerName', () => ({ resolveOwnerName: vi.fn(async () => 'Owen') }));
vi.mock('$lib/utils/folderAccess', () => ({
	folderAccessCached: () => false,
	probeFolderAccess: vi.fn(async () => false)
}));
vi.mock('$lib/api/endpoints/users', () => ({
	resolveUser: vi.fn(async (id: string) => ({
		id,
		name: 'Owen',
		email: 'owen@example.test',
		image: null,
		isExternal: false,
		isOnline: false
	}))
}));
vi.mock('$lib/api/endpoints/partners', () => ({
	listPartnerShares: vi.fn(),
	acceptPartnerShare: vi.fn(),
	removePartnerShare: vi.fn()
}));

import { fetchSharedWithMe } from '$lib/api/endpoints/grants';
import { listPartnerShares } from '$lib/api/endpoints/partners';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import SharedWithMePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

function signedIn(isExternal: boolean) {
	session.me = { full: { user: { id: 'u1', is_external: isExternal } } } as never;
}

beforeEach(() => {
	vi.clearAllMocks();
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
	signedIn(false);
	m(fetchSharedWithMe).mockResolvedValue({ items: [], next_cursor: null });
	m(listPartnerShares).mockResolvedValue([
		{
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
			expires_at: null
		}
	]);
});

it('shows what partner organizations shared, above the list', async () => {
	render(SharedWithMePage);
	const panel = await screen.findByTestId('partner-shares-panel');
	expect(panel.textContent).toContain('Shared by partner organizations');
	expect(panel.textContent).toContain('Ada Lindqvist at Aurora GmbH');
});

// Pin: with the feature off, nothing of it is on the page and the server
// is not asked. The call would answer 404, and the card would then put a
// line about partner organizations on a server that has none.
it('mounts nothing and asks nothing when the feature is off', async () => {
	serverConfig.features = { ...serverConfig.features, partner_sharing: false };
	const { container } = render(SharedWithMePage);
	await waitFor(() => expect(fetchSharedWithMe).toHaveBeenCalled());
	expect(listPartnerShares).not.toHaveBeenCalled();
	expect(screen.queryByTestId('partner-shares-panel')).toBeNull();
	expect(container.textContent).not.toContain('partner');
});

// Pin: this page is where a guest lands. The server refuses a guest (403)
// on everything about partner organizations, so the card is not mounted
// for one: no refused call, and no "could not be loaded" line on the
// first page they see.
it('mounts nothing and asks nothing for a guest', async () => {
	signedIn(true);
	const { container } = render(SharedWithMePage);
	await waitFor(() => expect(fetchSharedWithMe).toHaveBeenCalled());
	expect(listPartnerShares).not.toHaveBeenCalled();
	expect(screen.queryByTestId('partner-shares-panel')).toBeNull();
	expect(container.textContent).not.toContain('partner');
});

// Pin: heading order. The card's "Shared by partner organizations" is an h2,
// and it sat ABOVE the page's h1, which lives in the list's toolbar: a
// screen reader met a level-2 heading before the page title, and the page
// outline started with a section of nothing. While the card has shares the
// title is drawn before it (once: not in the toolbar as well).
it('puts the page title before the heading of the partner card', async () => {
	const { container } = render(SharedWithMePage);
	await screen.findByTestId('partner-shares-panel');

	const headings = [...container.querySelectorAll('h1, h2')];
	expect(headings.map((h) => `${h.tagName} ${h.textContent?.trim()}`)).toEqual([
		'H1 Shared with me',
		'H2 Shared by partner organizations'
	]);
	expect(container.querySelector('.rl-toolbar-title')).toBeNull();
	// Moving the title must not make the card anew. A card mounted a second
	// time reads its list again and reports no shares while it does, which
	// moves the title back, which mounts it again: the page would flicker
	// between the two for as long as it is open.
	expect(listPartnerShares).toHaveBeenCalledTimes(1);
});

// The other half: with nothing from a partner the card draws nothing, and
// the page is exactly as it is without the feature, title in the toolbar.
it('keeps the title in the toolbar when no partner shared anything', async () => {
	m(listPartnerShares).mockResolvedValue([]);
	const { container } = render(SharedWithMePage);
	await waitFor(() => expect(listPartnerShares).toHaveBeenCalled());
	await waitFor(() => expect(fetchSharedWithMe).toHaveBeenCalled());

	const h1 = container.querySelectorAll('h1');
	expect(h1).toHaveLength(1);
	expect(h1[0].classList.contains('rl-toolbar-title')).toBe(true);
	expect(container.querySelector('h2')).toBeNull();
});

// Pin: the list's empty state under a card that shows shares. The ordinary
// list was empty (nobody here shared anything), the card above it listed a
// folder from a partner, and the page said "Nothing has been shared with you
// yet." between the two. The list now says only what is true of itself.
it('does not say that nothing was shared while the partner card shows shares', async () => {
	const { container } = render(SharedWithMePage);
	await screen.findByTestId('partner-shares-panel');
	await waitFor(() => expect(fetchSharedWithMe).toHaveBeenCalled());

	expect(await screen.findByText('Nothing else has been shared with you yet.')).toBeTruthy();
	expect(container.textContent).not.toContain('Nothing has been shared with you yet.');
});

// And when neither has anything, the sentence is the one it always was.
it('says that nothing was shared when no partner shared anything either', async () => {
	m(listPartnerShares).mockResolvedValue([]);
	const { container } = render(SharedWithMePage);
	await waitFor(() => expect(listPartnerShares).toHaveBeenCalled());

	expect(await screen.findByText('Nothing has been shared with you yet.')).toBeTruthy();
	expect(container.textContent).not.toContain('Nothing else');
});

// Pin: the partner list could not be loaded, and the ordinary list is empty.
// The page then showed the card's "What partner organizations shared with
// you could not be loaded right now." and, under it, "Nothing has been
// shared with you yet.": a claim it could not make, because a partner may
// well have shared something. The card tells the page that its list failed,
// and the page says only what is true either way. A failed list is not
// shares, so the title stays where it is without them, in the toolbar.
it('does not say that nothing was shared when the partner list could not be loaded', async () => {
	m(listPartnerShares).mockRejectedValue(new Error('Service unavailable'));
	const { container } = render(SharedWithMePage);
	const failed = await screen.findByTestId('partner-shares-load-failed');
	expect(failed.textContent).toContain(
		'What partner organizations shared with you could not be loaded right now.'
	);
	await waitFor(() => expect(fetchSharedWithMe).toHaveBeenCalled());

	expect(await screen.findByText('Nothing else has been shared with you yet.')).toBeTruthy();
	expect(container.textContent).not.toContain('Nothing has been shared with you yet.');

	const h1 = container.querySelectorAll('h1');
	expect(h1).toHaveLength(1);
	expect(h1[0].classList.contains('rl-toolbar-title')).toBe(true);
});
