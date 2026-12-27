import { describe, it, expect, vi, beforeEach } from 'vitest';

// Only the request is mocked; the rest of the module is pure and stays real
// (`partnerContactsFormat` reads from it too). The stores are real as well.
vi.mock('$lib/api/endpoints/partners', async (original) => {
	const real = await original<typeof import('$lib/api/endpoints/partners')>();
	return { ...real, listPartnerContacts: vi.fn() };
});

import { listPartnerContacts, type PartnerContactDto } from '$lib/api/endpoints/partners';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import { shareRoles } from '$lib/utils/grantFormat';
import {
	PARTNER_ROLES,
	loadPartnerContacts,
	matchPartnerContacts,
	partnerContactByEmail,
	partnerContactFinder,
	partnerContactRecipient,
	partnerRoleChoices,
	partnerSharingApplies
} from './partnerContacts';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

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

describe('where partner contacts are offered', () => {
	// The server takes a file or a folder and answers 403 for anything else.
	// Offering a contact on a drive or a calendar would be a row that can
	// only end in a refusal.
	it('applies to files and folders only', () => {
		expect(partnerSharingApplies('file')).toBe(true);
		expect(partnerSharingApplies('folder')).toBe(true);
		expect(partnerSharingApplies('drive')).toBe(false);
		expect(partnerSharingApplies('calendar')).toBe(false);
		expect(partnerSharingApplies('')).toBe(false);
	});
});

describe('loading the contacts for a surface that only marks them', () => {
	function signedIn(isExternal: boolean) {
		session.me = { full: { user: { id: 'u1', is_external: isExternal } } } as never;
	}

	beforeEach(() => {
		vi.clearAllMocks();
		serverConfig.features = { ...serverConfig.features, partner_sharing: true };
		signedIn(false);
		m(listPartnerContacts).mockResolvedValue([ada, bo]);
	});

	it('answers the contacts of a member on a server that has the feature on', async () => {
		expect(await loadPartnerContacts()).toEqual([ada, bo]);
		expect(listPartnerContacts).toHaveBeenCalledTimes(1);
	});

	// Pin: the gate is in the loader, not left to each surface. With the
	// feature off the route answers 404, and a guest is answered 403: a
	// surface that asked anyway would log a refused request every time it
	// opened. The share dialog and "Shared by me" both load through here,
	// so neither can forget one of the two conditions. The list is stubbed
	// with contacts on purpose: empty must come from the gate.
	it('asks nothing and answers none with the feature off, or for a guest', async () => {
		serverConfig.features = { ...serverConfig.features, partner_sharing: false };
		expect(await loadPartnerContacts()).toEqual([]);

		serverConfig.features = { ...serverConfig.features, partner_sharing: true };
		signedIn(true);
		expect(await loadPartnerContacts()).toEqual([]);

		expect(listPartnerContacts).not.toHaveBeenCalled();
	});

	// Pin: contacts are an addition to the surface that asks for them. A
	// failed request (the switch went off under an open tab, the network
	// dropped) must read as "no contacts", so the dialog still opens and
	// the list of shares still shows; thrown, it would take the surface
	// down with it.
	it('answers none, without throwing, when the request fails or is not a list', async () => {
		m(listPartnerContacts).mockRejectedValue(new Error('Not found'));
		expect(await loadPartnerContacts()).toEqual([]);

		m(listPartnerContacts).mockResolvedValue(null);
		expect(await loadPartnerContacts()).toEqual([]);
	});
});

describe('recognising a contact behind a share', () => {
	// Pin: a contact is recognised by id, as a USER subject, and never
	// guessed. A group or a link that happened to carry the same id is not
	// a person at a partner, and a user who is no contact is the colleague
	// they may well be: marking either "Partner" would narrow their roles
	// and take their email notice away.
	it('finds a user subject by the contact id, and nothing else', () => {
		const partnerOf = partnerContactFinder([ada, bo]);
		expect(partnerOf({ type: 'user', id: 'c-bo' })).toBe(bo);
		expect(partnerOf({ type: 'user', id: 'u-colleague' })).toBeUndefined();
		expect(partnerOf({ type: 'group', id: 'c-ada' })).toBeUndefined();
		expect(partnerOf({ type: 'token', id: 'c-ada' })).toBeUndefined();
		expect(partnerContactFinder([])({ type: 'user', id: 'c-ada' })).toBeUndefined();
	});
});

describe('a typed address that is a contact’s', () => {
	// Pin: the picker offers "Invite by email" for an address the directory
	// does not own, and an invitation makes a guest account here. Typed in
	// full, a contact's address is that contact: the picker asks this to
	// drop the invitation. Letter case and the spaces around it do not make
	// it another address.
	it('is that contact, whatever the letter case', () => {
		expect(partnerContactByEmail([ada, bo], 'ada@aurora.example')).toBe(ada);
		expect(partnerContactByEmail([ada, bo], '  Ada@Aurora.EXAMPLE ')).toBe(ada);
		const shouting = contact({ id: 'c-cy', email: 'Cy@Cirrus.Example' });
		expect(partnerContactByEmail([shouting], 'cy@cirrus.example')).toBe(shouting);
	});

	// Exact on purpose. Part of an address is still a search (it finds the
	// contact through `matchPartnerContacts`), and an address that merely
	// contains a contact's belongs to somebody else, who can be invited.
	it('is nobody for part of an address, or a longer one', () => {
		expect(partnerContactByEmail([ada], 'ada@aurora')).toBeUndefined();
		expect(partnerContactByEmail([ada], 'x.ada@aurora.example')).toBeUndefined();
		expect(partnerContactByEmail([ada], 'ada@aurora.example.org')).toBeUndefined();
	});

	// A partner may give no email for a person. An empty address must not
	// make that contact the answer to an empty box.
	it('is nobody for an empty box, even when a contact has no email', () => {
		const noEmail = contact({ id: 'c-none', email: '' });
		expect(partnerContactByEmail([noEmail, ada], '')).toBeUndefined();
		expect(partnerContactByEmail([noEmail, ada], '   ')).toBeUndefined();
	});
});

describe('finding a contact from what was typed', () => {
	// A person is remembered by any of four things: their name, their
	// address, the organization, or the organization's address. Matching the
	// name alone would make "everyone at Aurora" a search that finds nobody.
	it('matches the name, the email, the organization and its address', () => {
		const all = [ada, bo];
		expect(matchPartnerContacts(all, 'lindq').map((c) => c.id)).toEqual(['c-ada']);
		expect(matchPartnerContacts(all, 'bo@bore').map((c) => c.id)).toEqual(['c-bo']);
		expect(matchPartnerContacts(all, 'aurora gmbh').map((c) => c.id)).toEqual(['c-ada']);
		expect(matchPartnerContacts(all, 'files.borealis').map((c) => c.id)).toEqual(['c-bo']);
	});

	// People type names in lower case and paste addresses in whatever case
	// they came in. A case-sensitive match fails silently: the contact is
	// simply not offered.
	it('ignores letter case and the spaces around the query', () => {
		expect(matchPartnerContacts([ada], '  ADA LIND ').map((c) => c.id)).toEqual(['c-ada']);
		expect(matchPartnerContacts([ada], 'AURORA.EXAMPLE').map((c) => c.id)).toEqual(['c-ada']);
	});

	// An empty box must not list every contact: the picker opens under the
	// field on results, so that would drop the whole contact list over the
	// dialog each time the field is cleared.
	it('finds nothing for an empty query, and nothing that does not match', () => {
		expect(matchPartnerContacts([ada, bo], '')).toEqual([]);
		expect(matchPartnerContacts([ada, bo], '   ')).toEqual([]);
		expect(matchPartnerContacts([ada, bo], 'zeta')).toEqual([]);
	});

	// The picker shows a few rows. Were a paused partner's people listed in
	// the order they arrived, they could fill those rows with entries nobody
	// can pick and hide the contact that works.
	it('puts contacts that can be shared with before paused ones', () => {
		const paused = contact({ id: 'c-old', name: 'Ada Old', usable: false });
		const found = matchPartnerContacts([paused, ada], 'ada');
		expect(found.map((c) => c.id)).toEqual(['c-ada', 'c-old']);
	});

	it('leaves the list it was given as it was', () => {
		const paused = contact({ id: 'c-old', name: 'Ada Old', usable: false });
		const all = [paused, ada];
		matchPartnerContacts(all, 'ada');
		expect(all.map((c) => c.id)).toEqual(['c-old', 'c-ada']);
	});
});

describe('a contact as a recipient', () => {
	// The contact's id is the subject of the grant, as a USER. Any other
	// shape (an email subject, the partner's id) would either invite a guest
	// account here or share with nobody.
	it('is a user subject by the contact id, with the organization beside the name', () => {
		expect(partnerContactRecipient(ada)).toEqual({
			type: 'user',
			id: 'c-ada',
			label: 'Ada Lindqvist',
			sublabel: 'Aurora GmbH'
		});
	});

	// A partner may send no name, and an administrator may not have named
	// the organization. A blank row in the picker cannot be told from a
	// rendering fault, so each line falls back to the next thing known.
	it('falls back to the email and to the organization address', () => {
		const bare = contact({ name: ' ', partner_name: '' });
		const r = partnerContactRecipient(bare);
		expect(r.label).toBe('ada@aurora.example');
		expect(r.sublabel).toBe('cloud.aurora.example');
	});
});

describe('roles for a partner contact', () => {
	// The server refuses every role but these two with 403. Offering
	// "Can manage", "Can comment" or "Secure view" for a contact would be
	// offering a refusal.
	it('offers view and edit, and nothing else', () => {
		const offered = partnerRoleChoices(shareRoles());
		expect(offered.map((r) => r.v)).toEqual(['editor', 'viewer']);
		expect([...PARTNER_ROLES].sort()).toEqual(['editor', 'viewer']);
	});

	// The add form lists roles safest first, the member list most privileged
	// first. Narrowing must not reorder either.
	it('keeps the order of the list it narrows', () => {
		const ascending = [...shareRoles()].reverse();
		expect(partnerRoleChoices(ascending).map((r) => r.v)).toEqual(['viewer', 'editor']);
	});

	// A select whose value is not among its options shows a different role
	// from the one held, and saving from it would change the person. The
	// server never gives a contact another role, but the row must stay true
	// to whatever it finds.
	it('keeps the role a member already holds among the choices', () => {
		const offered = partnerRoleChoices(shareRoles(), 'owner');
		expect(offered.map((r) => r.v)).toEqual(['owner', 'editor', 'viewer']);
	});
});
