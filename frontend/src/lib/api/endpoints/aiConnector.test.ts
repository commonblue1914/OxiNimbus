import { describe, it, expect, vi, beforeEach } from 'vitest';

// The real `apiErrorFromResponse`: what is checked here is that its
// `errorType` reaches the page.
vi.mock('$lib/api/client', async (original) => ({
	...(await original<typeof import('$lib/api/client')>()),
	apiFetch: vi.fn()
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { ApiError, apiFetch } from '$lib/api/client';
import { answerAiSignInRequest, createAiKey, disconnectAiApp } from './aiConnector';

const fetchMock = vi.mocked(apiFetch);

function answer(status: number, body?: unknown): Response {
	return new Response(body === undefined ? null : JSON.stringify(body), { status });
}

beforeEach(() => vi.resetAllMocks());

describe('answering an app', () => {
	it('sends yes and no to their own addresses, and hands back where to go', async () => {
		const back = 'http://127.0.0.1:4711/cb?code=abc';
		fetchMock.mockImplementation(async () => answer(200, { redirect_to: back }));
		expect(await answerAiSignInRequest('ab12', true)).toBe(back);
		expect(await answerAiSignInRequest('ab12', false)).toBe(back);
		expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([
			'/api/ai-connector/requests/ab12/approve',
			'/api/ai-connector/requests/ab12/deny'
		]);
		const init = fetchMock.mock.calls[0][1];
		expect(init?.method).toBe('POST');
		expect(init?.headers).toMatchObject({ 'X-CSRF-Token': 't' });
	});

	// The browser follows the address as the person who just said yes, so an
	// address that runs as a script would run with their session.
	it.each([
		'javascript:alert(document.cookie)',
		'JavaScript:alert(1)',
		'data:text/html,<script>alert(1)</script>',
		'/files',
		''
	])('refuses to hand back %s', async (redirect_to) => {
		fetchMock.mockResolvedValue(answer(200, { redirect_to }));
		await expect(answerAiSignInRequest('ab12', true)).rejects.toThrow();
	});
});

describe('refusals', () => {
	// The consent page has a text for each `errorType`. Without the type
	// they would all read "That did not work".
	it('keep the type the server gave', async () => {
		fetchMock.mockImplementation(async () =>
			answer(409, { error_type: 'AiTooManyConnections', message: 'Disconnect one first.' })
		);
		const refused = await answerAiSignInRequest('ab12', true).catch((e: unknown) => e);
		expect(refused).toBeInstanceOf(ApiError);
		expect(refused).toMatchObject({ status: 409, errorType: 'AiTooManyConnections' });
		await expect(createAiKey({ name: 'Laptop' })).rejects.toBeInstanceOf(ApiError);
		await expect(disconnectAiApp('c1')).rejects.toBeInstanceOf(ApiError);
	});

	it('disconnecting is done without a body to read', async () => {
		fetchMock.mockResolvedValue(answer(204));
		await expect(disconnectAiApp('c 1')).resolves.toBeUndefined();
		expect(fetchMock).toHaveBeenCalledWith(
			'/api/ai-connector/connections/c%201',
			expect.objectContaining({ method: 'DELETE' })
		);
	});
});
