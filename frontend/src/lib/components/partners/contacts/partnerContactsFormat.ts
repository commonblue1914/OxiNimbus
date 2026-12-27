/**
 * Small helpers shared by the "Partner contacts" page and its cards, so a
 * contact reads the same in the list, in the panel an invitation link
 * opens, and under the box a pasted code is accepted from.
 *
 * Everything a contact carries (name, email, organization) was written by
 * another organization. These helpers only ever return it as plain text;
 * nothing here builds markup, a class name or an address from it.
 */
import {
	inviteFromLink,
	type PartnerContactDto,
	type PartnerInviteAnswer
} from '$lib/api/endpoints/partners';
import { t } from '$lib/i18n/index.svelte';
import { dateTimeFormatFor } from '$lib/utils/display';

/** An invitation that arrived as a link (`?token=…&providerDomain=…`). */
export type LinkInvite = Extract<PartnerInviteAnswer, { token: string }>;

/**
 * The invitation an address carries, or `null`. `inviteFromLink` answers
 * with the wider type that also covers a pasted code; an address never
 * holds one of those.
 */
export function linkInviteFrom(params: URLSearchParams): LinkInvite | null {
	const answer = inviteFromLink(params);
	return answer && 'token' in answer ? answer : null;
}

/** Tells two arrivals apart: the same link twice is one invitation. */
export function linkInviteKey(invite: LinkInvite): string {
	return `${invite.providerDomain}\n${invite.token}`;
}

/**
 * The address in an invitation link, fit to repeat on screen, or `null`.
 *
 * A link can be written by anyone, and its address is shown in the title
 * of the panel that asks "accept?". Repeating it as typed would let the
 * link's author put a sentence of their own there ("your administrator
 * asks you to press Accept"). So only something shaped like a server
 * address (`cloud.partner.example`, with or without a port) is shown; the
 * server still gets the address exactly as it arrived and decides.
 */
export function hostToShow(raw: string): string | null {
	const host = raw
		.trim()
		.replace(/^https?:\/\//i, '')
		.replace(/\/+$/, '');
	const shaped = /^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?(?::\d{1,5})?$/i.test(host);
	return shaped && host.length <= 253 ? host : null;
}

/** The name to show for a contact: their name, else their email. */
export function contactLabel(contact: Pick<PartnerContactDto, 'name' | 'email'>): string {
	return (
		contact.name.trim() || contact.email.trim() || t('partners.contact_unnamed', 'Unnamed contact')
	);
}

/** The organization to show for a contact: its name, else its address. */
export function contactPartnerLabel(
	contact: Pick<PartnerContactDto, 'partner_name' | 'partner_host'>
): string {
	return contact.partner_name.trim() || contact.partner_host;
}

/** What to tell the person once an invitation made someone their contact. */
export function nowContactMessage(contact: PartnerContactDto): string {
	return t(
		'partners.now_contact',
		{ name: contactLabel(contact), partner: contactPartnerLabel(contact) },
		'{{name}} at {{partner}} is now your contact. You can now share files and folders with each other.'
	);
}

/**
 * The list with `contact` in it: in place when it is already there (an
 * invitation accepted twice answers the same person), first otherwise so
 * the new contact is the one the eye lands on.
 */
export function upsertContact(
	list: readonly PartnerContactDto[],
	contact: PartnerContactDto
): PartnerContactDto[] {
	return list.some((c) => c.id === contact.id)
		? list.map((c) => (c.id === contact.id ? contact : c))
		: [contact, ...list];
}

/** Hoisted so both callers share one cached formatter. */
const INVITE_EXPIRY_OPTS: Intl.DateTimeFormatOptions = { dateStyle: 'medium', timeStyle: 'short' };

/**
 * Until when an invitation can be accepted: the day and the time. An
 * invitation lasts 24 hours, so the day alone (`formatDate`) would not say
 * whether it still works this afternoon. One function so the panel that
 * shows a new invitation and the list of open ones word the same moment
 * the same way. `''` for a time that cannot be read.
 */
export function inviteExpiryLabel(iso: string): string {
	const at = new Date(iso);
	if (Number.isNaN(at.getTime())) return '';
	return dateTimeFormatFor(undefined, INVITE_EXPIRY_OPTS).format(at);
}

/**
 * Is this a link to a website? The acceptance link comes from what the
 * partner's server published about itself, so it is not ours to trust:
 * only `https://` and `http://` are handed to the person to pass on, never
 * a `javascript:` or `data:` address dressed up as a link.
 */
export function isWebLink(link: string | null | undefined): link is string {
	return typeof link === 'string' && /^https?:\/\//i.test(link.trim());
}
