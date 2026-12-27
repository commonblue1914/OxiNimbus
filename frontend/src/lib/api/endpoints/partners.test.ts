import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', () => ({
	apiFetch: vi.fn(),
	apiJson: vi.fn(),
	apiErrorFromResponse: vi.fn(async () => new Error('refused'))
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { apiFetch, apiJson } from '$lib/api/client';
import {
	acceptPartnerInvite,
	acceptPartnerShare,
	addPartner,
	browsePartnerShare,
	createPartnerInvite,
	createPartnerShareFolder,
	inviteFromLink,
	partnerShareDownloadUrl,
	removePartner,
	sharePath,
	suspendPartner,
	uploadToPartnerShare
} from './partners';

const fetchMock = apiFetch as unknown as ReturnType<typeof vi.fn>;
const jsonMock = apiJson as unknown as ReturnType<typeof vi.fn>;

beforeEach(() => vi.clearAllMocks());

function answer(status: number, body?: unknown): Response {
	return new Response(body === undefined ? null : JSON.stringify(body), { status });
}

function lastCall(): { url: string; init: RequestInit & { headers: Record<string, string> } } {
	const [url, init] = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
	return { url, init };
}

describe('paths inside a share', () => {
	// The server takes names separated by `/` in one query value. A space,
	// `#`, `?` or `&` in a name must reach it as part of that value: left
	// bare, `a&b.txt` would end the value and `#1.txt` would never be sent.
	it('sends each name as written, in one encoded value', async () => {
		jsonMock.mockResolvedValueOnce({});
		await browsePartnerShare('s1', sharePath(['Q3 plans', 'a&b #1?.txt']));
		expect(jsonMock.mock.calls[0][0]).toBe(
			'/api/partner-shares/s1/items?path=Q3%20plans%2Fa%26b%20%231%3F.txt'
		);
	});

	it("leaves the path out for the share's top", async () => {
		jsonMock.mockResolvedValueOnce({});
		await browsePartnerShare('s1');
		expect(jsonMock.mock.calls[0][0]).toBe('/api/partner-shares/s1/items');
		expect(partnerShareDownloadUrl('s1')).toBe('/api/partner-shares/s1/content');
		expect(sharePath([])).toBe('');
		expect(sharePath(['', 'a', ''])).toBe('a');
	});

	it('downloads from the same path it lists', () => {
		expect(partnerShareDownloadUrl('s 1', 'Drafts/note.txt')).toBe(
			'/api/partner-shares/s%201/content?path=Drafts%2Fnote.txt'
		);
	});
});

describe('invitations', () => {
	// An acceptance link carries the two parts OpenCloud names `token` and
	// `providerDomain`. Half a link is not an invitation: sending it would
	// only earn a 400 the person cannot act on.
	it('reads an acceptance link, and nothing from half of one', () => {
		expect(inviteFromLink(new URLSearchParams('token=abc&providerDomain=cloud.example'))).toEqual({
			token: 'abc',
			providerDomain: 'cloud.example'
		});
		expect(inviteFromLink(new URLSearchParams('token=abc'))).toBeNull();
		expect(inviteFromLink(new URLSearchParams('providerDomain=cloud.example'))).toBeNull();
		expect(inviteFromLink(new URLSearchParams('token=%20&providerDomain=x'))).toBeNull();
		expect(inviteFromLink(new URLSearchParams(''))).toBeNull();
	});

	// The server takes a pasted code OR the two link parts, under different
	// keys. Sending a code as `token` reads as half a link and is refused.
	it('sends a pasted code and a link under their own keys', async () => {
		fetchMock.mockImplementation(async () => answer(200, { id: 'c1' }));
		await acceptPartnerInvite({ inviteCode: '  Y29kZQ  ' });
		expect(JSON.parse(lastCall().init.body as string)).toEqual({ invite_code: 'Y29kZQ' });
		await acceptPartnerInvite({ token: 'abc', providerDomain: 'cloud.example' });
		expect(JSON.parse(lastCall().init.body as string)).toEqual({
			token: 'abc',
			provider_domain: 'cloud.example'
		});
		expect(lastCall().url).toBe('/api/partners/invites/accept');
	});

	it('keeps an empty note out of a new invitation', async () => {
		fetchMock.mockImplementation(async () => answer(201, { id: 'i1', invite_code: 'x' }));
		await createPartnerInvite('p1', '   ');
		expect(JSON.parse(lastCall().init.body as string)).toEqual({ partner_id: 'p1', note: null });
		await createPartnerInvite('p1', ' for Bo ');
		expect(JSON.parse(lastCall().init.body as string)).toEqual({
			partner_id: 'p1',
			note: 'for Bo'
		});
	});
});

describe('calls that change something', () => {
	// Every one of these is refused without the CSRF header, and a refusal
	// must surface as an error: a silent failure here would show a partner
	// as removed, or a file as uploaded, when it was not.
	it('carry the CSRF header and throw on a refusal', async () => {
		fetchMock.mockImplementation(async () => answer(204));
		await removePartner('p1');
		expect(lastCall().init.method).toBe('DELETE');
		expect(lastCall().init.headers['X-CSRF-Token']).toBe('t');

		fetchMock.mockImplementation(async () => answer(403, { message: 'no' }));
		await expect(removePartner('p1')).rejects.toThrow('refused');
		await expect(addPartner({ host: 'cloud.example' })).rejects.toThrow('refused');
		await expect(suspendPartner('p1', true)).rejects.toThrow('refused');
		await expect(acceptPartnerShare('s1')).rejects.toThrow('refused');
		await expect(createPartnerShareFolder('s1', 'New')).rejects.toThrow('refused');
		await expect(uploadToPartnerShare('s1', 'a.txt', new Blob(['x']))).rejects.toThrow('refused');
	});

	// 201 and 204 come without a body; reading one as JSON would throw
	// after the server had already done the work.
	it('accept an answer without a body', async () => {
		fetchMock.mockImplementation(async () => answer(201));
		await expect(createPartnerShareFolder('s1', 'Drafts/New')).resolves.toBeUndefined();
		expect(JSON.parse(lastCall().init.body as string)).toEqual({ path: 'Drafts/New' });
		fetchMock.mockImplementation(async () => answer(204));
		await expect(removePartner('p1')).resolves.toBeUndefined();
	});

	// The file goes as the body itself (the server passes it straight on
	// and needs its size), never wrapped in a form.
	it('upload the file as the body, to its path', async () => {
		fetchMock.mockImplementation(async () => answer(204));
		const file = new Blob(['hello']);
		await uploadToPartnerShare('s1', 'Drafts/a b.txt', file);
		const { url, init } = lastCall();
		expect(url).toBe('/api/partner-shares/s1/content?path=Drafts%2Fa%20b.txt');
		expect(init.method).toBe('PUT');
		expect(init.body).toBe(file);
		expect(init.headers['Content-Type']).toBe('application/octet-stream');
		expect(init.headers['X-CSRF-Token']).toBe('t');
	});
});
