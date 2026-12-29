import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', async (original) => ({
	...(await original<typeof import('$lib/api/client')>()),
	apiFetch: vi.fn()
}));
vi.mock('$lib/api/csrf', () => ({ getCsrfHeaders: () => ({ 'X-CSRF-Token': 't' }) }));

import { ApiError, apiFetch } from '$lib/api/client';
import {
	askAiAssistant,
	saveAiAssistantSettings,
	sourcePath,
	withinLimits,
	type AiAssistantEventDto,
	type AiAssistantMessageDto
} from './aiAssistant';

const fetchMock = vi.mocked(apiFetch);

/** A response whose body arrives in the given pieces. */
function stream(pieces: string[]): Response {
	const encoder = new TextEncoder();
	const body = new ReadableStream<Uint8Array>({
		start(controller) {
			for (const piece of pieces) controller.enqueue(encoder.encode(piece));
			controller.close();
		}
	});
	return new Response(body, { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
}

const user = (text: string): AiAssistantMessageDto => ({ role: 'user', text });
const assistant = (text: string): AiAssistantMessageDto => ({ role: 'assistant', text });

beforeEach(() => vi.resetAllMocks());

describe('asking', () => {
	// The network cuts where it likes: in the middle of an event, in the
	// middle of a character. Each event must still arrive once and whole.
	it('reads events that arrive in pieces, and skips keep-alive lines', async () => {
		const answer = {
			type: 'answer',
			text: 'Nach dem Frost: süß.',
			sources: [],
			outcome: 'answered'
		};
		const whole =
			`data: {"type":"searching","query":"quince"}\n\n` +
			`: keep-alive\n\n` +
			`data: {"type":"reading","title":"quince.txt"}\n\n` +
			`data: ${JSON.stringify(answer)}\n\n`;
		const bytes = new TextEncoder().encode(whole);
		// Byte by byte: splits the two-byte characters too.
		const body = new ReadableStream<Uint8Array>({
			start(controller) {
				for (const byte of bytes) controller.enqueue(new Uint8Array([byte]));
				controller.close();
			}
		});
		fetchMock.mockResolvedValue(new Response(body, { status: 200 }));
		const seen: AiAssistantEventDto[] = [];
		await askAiAssistant([user('when?')], (e) => seen.push(e));
		expect(seen).toEqual([
			{ type: 'searching', query: 'quince' },
			{ type: 'reading', title: 'quince.txt' },
			answer
		]);
	});

	it('ignores what it does not know, and reads a last event without an empty line', async () => {
		fetchMock.mockResolvedValue(
			stream([
				'data: {"type":"thinking_aloud","text":"x"}\r\n\r\n',
				'data: not json\n\n',
				'data: {"type":"error","reason":"timed_out"}'
			])
		);
		const seen: AiAssistantEventDto[] = [];
		await askAiAssistant([user('hm')], (e) => seen.push(e));
		expect(seen).toEqual([{ type: 'error', reason: 'timed_out' }]);
	});

	it('posts the conversation, with the CSRF header', async () => {
		fetchMock.mockResolvedValue(stream([]));
		await askAiAssistant([user('a'), assistant('b'), user('c')], () => {});
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/ai-assistant/ask');
		expect(init?.method).toBe('POST');
		expect(init?.headers).toMatchObject({ 'X-CSRF-Token': 't' });
		expect(JSON.parse(String(init?.body))).toEqual({
			messages: [user('a'), assistant('b'), user('c')]
		});
	});

	// The page words each refusal by its `errorType`.
	it.each([
		[404, 'AiAssistantOff'],
		[409, 'AiAssistantBusy'],
		[429, 'RateLimited']
	])('hands on a %i with its error type', async (status, error_type) => {
		fetchMock.mockResolvedValue(
			new Response(JSON.stringify({ error: 'no', error_type }), { status })
		);
		const refused = await askAiAssistant([user('x')], () => {}).catch((e: unknown) => e);
		expect(refused).toBeInstanceOf(ApiError);
		expect((refused as ApiError).errorType).toBe(error_type);
	});
});

describe('a long conversation', () => {
	it('is left alone while it fits', () => {
		const talk = [user('a'), assistant('b'), user('c')];
		expect(withinLimits(talk)).toEqual(talk);
	});

	// The server refuses more than 40 messages, and a conversation that
	// starts with the assistant: the oldest exchanges go, whole.
	it('drops the oldest exchanges and still starts with the person', () => {
		const talk: AiAssistantMessageDto[] = [];
		for (let i = 0; i < 30; i++) talk.push(user(`q${i}`), assistant(`a${i}`));
		talk.push(user('last'));
		const kept = withinLimits(talk);
		expect(kept.length).toBeLessThanOrEqual(40);
		expect(kept[0].role).toBe('user');
		expect(kept.at(-1)).toEqual(user('last'));
		expect(kept).toEqual(talk.slice(talk.length - kept.length));
	});

	it('drops by size too, and always keeps the question', () => {
		const big = 'x'.repeat(40_000);
		const kept = withinLimits([user(big), assistant(big), user('now')]);
		expect(kept).toEqual([user('now')]);
	});
});

describe('a source', () => {
	// The address comes from the server, but the person follows it: only a
	// path inside this app is taken from it.
	it.each([
		['https://files.example.com/files/ab?file=cd', '/files/ab?file=cd'],
		['/files/ab?file=cd', '/files/ab?file=cd'],
		['javascript:alert(1)', null],
		['data:text/html,x', null]
	])('opens %s at %s', (url, path) => {
		expect(sourcePath({ id: 'cd', title: 't', url })).toBe(path);
	});
});

describe('the settings', () => {
	// Leaving the key out keeps the stored one; an empty string removes it.
	// The card depends on the difference reaching the server as it is.
	it('sends the document as it is, key or no key', async () => {
		fetchMock.mockImplementation(async () => new Response('{}', { status: 200 }));
		const wanted = {
			enabled: true,
			api_style: 'openai' as const,
			base_url: 'http://ollama:11434/v1',
			model: 'llama',
			protected_files: 'block' as const
		};
		await saveAiAssistantSettings(wanted);
		await saveAiAssistantSettings({ ...wanted, api_key: '' });
		const sent = fetchMock.mock.calls.map((c) => JSON.parse(String(c[1]?.body)));
		expect('api_key' in sent[0]).toBe(false);
		expect(sent[1].api_key).toBe('');
		expect(fetchMock.mock.calls[0][1]?.method).toBe('PUT');
	});
});
