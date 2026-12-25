import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/client')>();
	return {
		...actual,
		apiFetch: vi.fn(),
		apiJson: vi.fn(),
		apiErrorFromResponse: vi.fn(async () => new Error('refused'))
	};
});
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { ApiError, apiFetch, apiJson } from '$lib/api/client';
import {
	acceptFailure,
	createComment,
	decideSuggestion,
	fetchCommentsStatus,
	fetchSuggestionBase,
	setThreadResolved
} from './comments';

const fetchMock = apiFetch as unknown as ReturnType<typeof vi.fn>;
const jsonMock = apiJson as unknown as ReturnType<typeof vi.fn>;

function ok(body: unknown = {}) {
	return { ok: true, status: 200, json: async () => body };
}

beforeEach(() => vi.clearAllMocks());

describe('comments wrappers', () => {
	it('reads anything but true as off', async () => {
		jsonMock.mockResolvedValueOnce({ enabled: true });
		expect(await fetchCommentsStatus()).toBe(true);
		expect(jsonMock).toHaveBeenCalledWith('/api/comments/status', expect.anything());
		jsonMock.mockResolvedValueOnce({});
		expect(await fetchCommentsStatus()).toBe(false);
	});

	// Pin: the server's body is `deny_unknown_fields`, and an anchor is not
	// allowed on a reply. Sending `anchor: {}` or `thread_id: null` with
	// every call would turn a harmless default into a 400 the day the
	// server tightens either field.
	it('sends only the fields a comment uses', async () => {
		fetchMock.mockResolvedValue(ok({ comment: {}, people: [], unreachable_mentions: [] }));
		await createComment('f1', 'hello');
		await createComment('f1', 'reply', { threadId: 't1' });
		await createComment('f1', 'quoted', { anchor: { quote: 'x' } });
		const bodies = fetchMock.mock.calls.map((c) => JSON.parse(c[1].body));
		expect(bodies).toEqual([
			{ body: 'hello' },
			{ body: 'reply', thread_id: 't1' },
			{ body: 'quoted', anchor: { quote: 'x' } }
		]);
		expect(fetchMock.mock.calls[0][0]).toBe('/api/files/f1/comments');
		expect(fetchMock.mock.calls[0][1].headers['X-CSRF-Token']).toBe('t');
	});

	it('resolves and reopens a thread by its first comment', async () => {
		fetchMock.mockResolvedValue({ ok: true, status: 204 });
		await setThreadResolved('f1', 'c1', true);
		await setThreadResolved('f1', 'c1', false);
		expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([
			'/api/files/f1/comments/c1/resolve',
			'/api/files/f1/comments/c1/reopen'
		]);
	});

	// Pin: accept and reject read a JSON body (`{}` at least), and the
	// server's JSON extractor refuses a POST without one (415); withdraw
	// takes none. Dropping the empty body when there is no note would
	// break every plain accept.
	it('sends a body to accept and reject, none to withdraw', async () => {
		fetchMock.mockResolvedValue(ok({ suggestion: {} }));
		await decideSuggestion('f1', 's1', 'accept');
		await decideSuggestion('f1', 's1', 'reject', '  not now  ');
		await decideSuggestion('f1', 's1', 'withdraw');
		const [accept, reject, withdraw] = fetchMock.mock.calls;
		expect(accept[0]).toBe('/api/files/f1/suggestions/s1/accept');
		expect(accept[1].body).toBe('{}');
		expect(JSON.parse(reject[1].body)).toEqual({ note: 'not now' });
		expect(withdraw[1].body).toBeUndefined();
	});
});

describe('acceptFailure', () => {
	const err = (status: number, type?: string) => new ApiError(status, '', '/x', type);

	// Pin: a conflict and a lost race both answer with a refusal, but they
	// ask different things of the reviewer (wait for the author, or just
	// try again). Collapsing them would tell a reviewer to retry something
	// that can only fail.
	it('tells a conflict, a lost race and a settled suggestion apart', () => {
		expect(acceptFailure(err(409, 'SuggestionConflict'))).toBe('conflict');
		expect(acceptFailure(err(412, 'PreconditionFailed'))).toBe('stale');
		expect(acceptFailure(err(409, 'Conflict'))).toBe('busy');
		expect(acceptFailure(err(500))).toBeNull();
		expect(acceptFailure(new Error('x'))).toBeNull();
	});
});

describe('fetchSuggestionBase', () => {
	const hash = 'abcdef0123456789' + '0'.repeat(48);
	function response(bytes: Uint8Array, etag: string | null) {
		return {
			ok: true,
			status: 200,
			headers: new Headers(etag ? { ETag: etag } : {}),
			arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length)
		};
	}

	// Pin: the server compares bytes. A decoder that drops the byte-order
	// mark (the browser's default) would make every suggestion on such a
	// file propose deleting it.
	it('keeps a byte-order mark', async () => {
		fetchMock.mockResolvedValue(
			response(new Uint8Array([0xef, 0xbb, 0xbf, 0x68, 0x69]), `"${hash.slice(0, 16)}-1"`)
		);
		expect(await fetchSuggestionBase('f1', hash)).toBe('\ufeffhi');
	});

	it('answers null when the file changed since the listing', async () => {
		fetchMock.mockResolvedValue(response(new TextEncoder().encode('hi'), '"ffffffffffffffff-1"'));
		expect(await fetchSuggestionBase('f1', hash)).toBeNull();
	});

	// Pin: bytes that are not UTF-8 must not become replacement characters
	// the suggestion would then "propose".
	it('refuses text that is not UTF-8', async () => {
		fetchMock.mockResolvedValue(response(new Uint8Array([0xff, 0xfe, 0x00]), null));
		await expect(fetchSuggestionBase('f1', hash)).rejects.toThrow();
	});
});
