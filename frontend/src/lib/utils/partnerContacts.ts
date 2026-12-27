/**
 * Partner contacts as a sharing surface needs them.
 *
 * A contact is a person at a partner organization the caller exchanged an
 * invitation with (`$lib/api/endpoints/partners`). Sharing with one goes
 * through the ordinary grants API with the contact's `id` as a user
 * subject, so a surface that already shares with people needs only four
 * things on top: where the feature applies, which contacts a typed query
 * matches, how a contact reads as a recipient, and which roles the server
 * accepts for one.
 *
 * A share that exists is not among them: its grant says itself whether it
 * went to a person at a partner organization (`is_partner`). A contact can
 * be removed while the share stays, and then only the grant still knows.
 *
 * They are here rather than in `ShareDialog.svelte` so they are pinned
 * without mounting the dialog, and so a second surface that shares with a
 * contact reads the same rules instead of writing them again. "Shared by
 * me" (`routes/shared`) is that second surface: it lists the grants the
 * dialog wrote, so it names such a person, narrows the roles and loads the
 * contacts through these same functions.
 *
 * One function asks the server (`loadPartnerContacts`); the rest is no
 * network, no state: the server decides every permission, these only
 * decide what is offered. How a contact is NAMED is not decided here
 * either: that is `partnerContactsFormat`, the one the "Partner contacts"
 * page uses, so a person reads the same in the list they are managed in
 * and in the dialog they are shared with from.
 */
import type { ShareRole } from '$lib/api/endpoints/grants';
import { listPartnerContacts, type PartnerContactDto } from '$lib/api/endpoints/partners';
import type { Recipient } from '$lib/api/endpoints/recipients';
import {
	contactLabel,
	contactPartnerLabel
} from '$lib/components/partners/contacts/partnerContactsFormat';
import { partnerSharingAvailable } from '$lib/utils/partnerSharing';

/**
 * Resource kinds that can be shared with a partner contact. The server
 * refuses the others (a drive, a calendar) with 403, so offering a contact
 * there would be a choice that can only fail.
 */
export function partnerSharingApplies(kind: string): boolean {
	return kind === 'file' || kind === 'folder';
}

/**
 * The caller's contacts, for a surface where they are an addition to a
 * list of other people: the share dialog, "Shared by me".
 *
 * None, and no request, unless the feature is this person's
 * (`partnerSharingAvailable`): the route answers 404 with the feature off
 * and 403 for a guest. None as well when the request fails, on purpose:
 * losing the contacts must cost such a surface the organizations' names, not
 * the surface. The likely failure is a 404 from a server whose switch went off
 * under an open tab.
 */
export async function loadPartnerContacts(): Promise<PartnerContactDto[]> {
	if (!partnerSharingAvailable()) return [];
	try {
		const list = await listPartnerContacts();
		return Array.isArray(list) ? list : [];
	} catch {
		return [];
	}
}

/**
 * Tells which of `contacts`, if any, is behind a grant's subject or a
 * pick.
 *
 * By id, and only for a user subject: a contact's id is one. No match says
 * nothing about a share that exists: ask its grant whether the person is at
 * a partner organization (`is_partner`), and this only for their name.
 */
export function partnerContactFinder(
	contacts: readonly PartnerContactDto[]
): (subject: { type: string; id: string }) => PartnerContactDto | undefined {
	const byId = new Map(contacts.map((c) => [c.id, c]));
	return (subject) => (subject.type === 'user' ? byId.get(subject.id) : undefined);
}

/**
 * The most contacts a picker lists for one query: the same ceiling as the
 * directory half of the search (`searchRecipients`), so one group cannot
 * push the other out of a short dropdown.
 */
export const PARTNER_PICKER_LIMIT = 8;

/**
 * The contacts whose name, email, organization name or organization
 * address contains `query`, whatever the letter case. Nothing for an empty
 * query: a picker lists matches, not the whole contact list.
 *
 * Contacts that can be shared with now come first, so a paused partner's
 * people never take the visible rows from the ones that work.
 */
export function matchPartnerContacts(
	contacts: readonly PartnerContactDto[],
	query: string
): PartnerContactDto[] {
	const q = query.trim().toLowerCase();
	if (!q) return [];
	return contacts
		.filter((c) =>
			[c.name, c.email, c.partner_name, c.partner_host].some((v) => v.toLowerCase().includes(q))
		)
		.sort((a, b) => Number(b.usable) - Number(a.usable));
}

/**
 * The contact whose email address is exactly `typed`, whatever the letter
 * case, or none.
 *
 * A picker offers "Invite by email" for a typed address nobody in the
 * directory owns, and an invitation makes a guest account here. For an
 * address that is a contact's, that would be a second, different account
 * for a person the caller already shares with through their own
 * organization, so the picker asks this first and offers the contact
 * alone. Exact on purpose: a partial address is still a search.
 */
export function partnerContactByEmail(
	contacts: readonly PartnerContactDto[],
	typed: string
): PartnerContactDto | undefined {
	const address = typed.trim().toLowerCase();
	if (!address) return undefined;
	return contacts.find((c) => c.email.trim().toLowerCase() === address);
}

/**
 * A contact as a share recipient. Its `id` is a user subject like any
 * other, which is the whole point: the grant is written through the same
 * call as for a colleague, and the server sends the share to the partner.
 * The second line is the organization, where a colleague has their email.
 */
export function partnerContactRecipient(c: PartnerContactDto): Recipient {
	return { type: 'user', id: c.id, label: contactLabel(c), sublabel: contactPartnerLabel(c) };
}

/**
 * The two roles a person at a partner organization can hold. The server
 * refuses every other one with 403: a partner's person reads or changes
 * the item from their own cloud, and nothing else can be said to their
 * server.
 */
export const PARTNER_ROLES: readonly ShareRole[] = ['viewer', 'editor'];

/**
 * Narrow a role list to what can be offered for a partner contact, keeping
 * the list's own order.
 *
 * `current` stays in whatever it is, for the same reason `offeredRoles`
 * keeps a member's own role: a picker that cannot show the role a person
 * holds shows another one instead, and saving from it would change them.
 */
export function partnerRoleChoices<T extends { v: ShareRole }>(
	roles: readonly T[],
	current?: ShareRole
): T[] {
	return roles.filter((r) => PARTNER_ROLES.includes(r.v) || r.v === current);
}
