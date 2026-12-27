/**
 * Sharing with partner organizations.
 *
 * Three surfaces, one module:
 *
 * - administrators keep the list of partner organizations
 *   (`/api/admin/tenant/partners`);
 * - a member reaches a person at a partner by invitation, which makes the
 *   two of them contacts (`/api/partners`); a contact's `id` is then shared
 *   with like any person, through the ordinary grants API;
 * - what people at partners shared with the caller stays on the partner's
 *   server and is read, downloaded and changed there through this server
 *   (`/api/partner-shares`).
 *
 * The server decides every permission; these wrappers only carry the
 * calls. The whole feature is off unless the operator turned it on:
 * `serverConfig.features.partner_sharing` says so, and every route answers
 * 404 when it is off. Design: `docs/architecture/partner-sharing.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	AddPartnerDto,
	PartnerChoiceDto,
	PartnerContactDto,
	PartnerDto,
	PartnerInviteDto,
	PartnerInviteListDto,
	PartnerListDto,
	PartnerShareDto,
	PartnerShareItemDto,
	PartnerShareListingDto,
	NewPartnerInviteDto,
	UpdatePartnerDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	AddPartnerDto,
	PartnerChoiceDto,
	PartnerContactDto,
	PartnerDto,
	PartnerInviteDto,
	PartnerInviteListDto,
	PartnerListDto,
	PartnerShareDto,
	PartnerShareItemDto,
	PartnerShareListingDto,
	NewPartnerInviteDto,
	UpdatePartnerDto
};

const ADMIN = '/api/admin/tenant/partners';
const MEMBER = '/api/partners';
const SHARES = '/api/partner-shares';
const enc = encodeURIComponent;

/** A mutation; answers the body, or nothing for 201/204 without one. */
async function send<T>(url: string, method: string, body?: unknown): Promise<T> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers:
			body === undefined
				? { ...getCsrfHeaders() }
				: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	// 201 and 204 come without a body here.
	const text = res.status === 204 ? '' : await res.text();
	return (text ? JSON.parse(text) : undefined) as T;
}

// ── Administrators: the partner list ────────────────────────────────────

/** This organization's address for partners and its partner list. */
export function fetchPartnerList(): Promise<PartnerListDto> {
	return apiJson<PartnerListDto>(ADMIN, { credentials: 'same-origin' });
}

/**
 * Choose the address partners know this organization by, one of
 * `own_host_choices`. Partners must use the new one from then on.
 */
export function setPartnerAddress(hostname: string): Promise<PartnerListDto> {
	return send<PartnerListDto>(`${ADMIN}/address`, 'PUT', { hostname });
}

/**
 * Approve an organization. The server asks the partner's server to
 * describe itself first and refuses (400) one that cannot be reached or
 * does not support sharing between organizations.
 */
export function addPartner(dto: AddPartnerDto): Promise<PartnerDto> {
	return send<PartnerDto>(ADMIN, 'POST', dto);
}

/** Replaces the name and the end date; an absent end date removes it. */
export function updatePartner(id: string, dto: UpdatePartnerDto): Promise<PartnerDto> {
	return send<PartnerDto>(`${ADMIN}/${enc(id)}`, 'PUT', dto);
}

/** Suspended: nothing is shared in either direction; everything is kept. */
export function suspendPartner(id: string, suspended: boolean): Promise<PartnerDto> {
	return send<PartnerDto>(`${ADMIN}/${enc(id)}/suspended`, 'PUT', { suspended });
}

/** Ask the partner's server to describe itself again; `last_error` says how it went. */
export function checkPartner(id: string): Promise<PartnerDto> {
	return send<PartnerDto>(`${ADMIN}/${enc(id)}/check`, 'POST');
}

/** Removes the partner with every share to and from its people. Cannot be undone. */
export function removePartner(id: string): Promise<void> {
	return send<void>(`${ADMIN}/${enc(id)}`, 'DELETE');
}

// ── Members: partners, invitations, contacts ────────────────────────────

/** The partners whose people can be invited now. */
export function listPartnerChoices(): Promise<PartnerChoiceDto[]> {
	return apiJson<PartnerChoiceDto[]>(MEMBER, { credentials: 'same-origin' });
}

/** The people at partners the caller can share with. */
export function listPartnerContacts(): Promise<PartnerContactDto[]> {
	return apiJson<PartnerContactDto[]>(`${MEMBER}/contacts`, { credentials: 'same-origin' });
}

/** Removes the contact from the caller's list. What was already shared stays shared. */
export function removePartnerContact(id: string): Promise<void> {
	return send<void>(`${MEMBER}/contacts/${enc(id)}`, 'DELETE');
}

/** The caller's invitations nobody has accepted yet. */
export function listPartnerInvites(): Promise<PartnerInviteListDto> {
	return apiJson<PartnerInviteListDto>(`${MEMBER}/invites`, { credentials: 'same-origin' });
}

/**
 * An invitation for one person at the partner, good for 24 hours. The
 * code in the answer is shown this once: the server keeps a fingerprint.
 */
export function createPartnerInvite(
	partnerId: string,
	note?: string
): Promise<NewPartnerInviteDto> {
	return send<NewPartnerInviteDto>(`${MEMBER}/invites`, 'POST', {
		partner_id: partnerId,
		note: note?.trim() ? note.trim() : null
	});
}

export function deletePartnerInvite(id: string): Promise<void> {
	return send<void>(`${MEMBER}/invites/${enc(id)}`, 'DELETE');
}

/** An invitation as it reached the caller. */
export type PartnerInviteAnswer =
	| { inviteCode: string }
	| { token: string; providerDomain: string };

/**
 * Accept an invitation from a person at a partner: the code as they sent
 * it, or the two parts of an acceptance link. They become a contact of
 * the caller, and the caller one of theirs.
 */
export function acceptPartnerInvite(answer: PartnerInviteAnswer): Promise<PartnerContactDto> {
	const body =
		'inviteCode' in answer
			? { invite_code: answer.inviteCode.trim() }
			: { token: answer.token, provider_domain: answer.providerDomain };
	return send<PartnerContactDto>(`${MEMBER}/invites/accept`, 'POST', body);
}

/**
 * The two parts of an acceptance link (`?token=…&providerDomain=…`), as
 * OpenCloud and OxiNimbus write them, or `null` when the address carries
 * no invitation.
 */
export function inviteFromLink(params: URLSearchParams): PartnerInviteAnswer | null {
	const token = params.get('token')?.trim();
	const providerDomain = params.get('providerDomain')?.trim();
	return token && providerDomain ? { token, providerDomain } : null;
}

// ── Members: what partners shared with the caller ───────────────────────

/** What people at partners shared with the caller, newest first. */
export function listPartnerShares(): Promise<PartnerShareDto[]> {
	return apiJson<PartnerShareDto[]>(SHARES, { credentials: 'same-origin' });
}

/** Accept a share so it can be opened. */
export function acceptPartnerShare(id: string): Promise<PartnerShareDto> {
	return send<PartnerShareDto>(`${SHARES}/${enc(id)}/accept`, 'POST');
}

/** Decline a pending share, or remove an accepted one from the caller's list. */
export function removePartnerShare(id: string): Promise<void> {
	return send<void>(`${SHARES}/${enc(id)}`, 'DELETE');
}

/**
 * A path inside a share from names: `['Drafts', 'a b.txt']` is
 * `Drafts/a b.txt`, and nothing is the share's top. Names are never
 * interpreted, so one that contains `/` cannot be addressed (no server
 * this talks to allows one).
 */
export function sharePath(names: readonly string[]): string {
	return names.filter((n) => n.length > 0).join('/');
}

function withPath(url: string, path: string): string {
	return path ? `${url}?path=${enc(path)}` : url;
}

/** The item at `path` and, for a folder, what is directly inside it, read from the partner now. */
export function browsePartnerShare(id: string, path = ''): Promise<PartnerShareListingDto> {
	return apiJson<PartnerShareListingDto>(withPath(`${SHARES}/${enc(id)}/items`, path), {
		credentials: 'same-origin'
	});
}

/**
 * Where a file in a share downloads from. Always a download: content
 * from another organization is never shown from this address, so this
 * goes in an `<a download>`, not in a viewer or an `<img>`.
 */
export function partnerShareDownloadUrl(id: string, path = ''): string {
	return withPath(`${SHARES}/${enc(id)}/content`, path);
}

/**
 * Store a file on the partner's server at `path`, replacing one of that
 * name. It is passed straight through: not kept, scanned or versioned
 * here. The server needs the size up front, which a `File` body gives.
 */
export async function uploadToPartnerShare(id: string, path: string, file: Blob): Promise<void> {
	const res = await apiFetch(withPath(`${SHARES}/${enc(id)}/content`, path), {
		method: 'PUT',
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/octet-stream', ...getCsrfHeaders() },
		body: file
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
}

/** Create a folder on the partner's server; `path` ends with the new name. */
export function createPartnerShareFolder(id: string, path: string): Promise<void> {
	return send<void>(`${SHARES}/${enc(id)}/folders`, 'POST', { path });
}
