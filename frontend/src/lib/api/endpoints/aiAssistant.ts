/**
 * The built-in AI assistant (`/api/ai-assistant`): asking a question
 * about one's files, and the organization's model
 * (`/api/admin/tenant/ai-assistant`).
 *
 * The server keeps no conversation. Every question goes with what was
 * said before, and the answer comes back as server-sent events.
 * Design: `docs/architecture/ai-assistant.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	AiAssistantDto,
	AiAssistantEventDto,
	AiAssistantMessageDto,
	AiAssistantSettingsDto,
	AiAssistantSourceDto,
	AiAssistantTestDto,
	SetAiAssistantSettingsDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	AiAssistantDto,
	AiAssistantEventDto,
	AiAssistantMessageDto,
	AiAssistantSettingsDto,
	AiAssistantSourceDto,
	AiAssistantTestDto,
	SetAiAssistantSettingsDto
};

const BASE = '/api/ai-assistant';
const SETTINGS = '/api/admin/tenant/ai-assistant';

/** The server's limits on one request (`ai_assistant_service.rs`). */
export const MAX_QUESTION_CHARS = 4000;
const MAX_MESSAGES = 40;
const MAX_CONVERSATION_CHARS = 60_000;

async function send(url: string, method: string, body?: unknown): Promise<Response> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return res;
}

/** Whether there is an assistant here, and where questions go. */
export function fetchAiAssistant(): Promise<AiAssistantDto> {
	return apiJson<AiAssistantDto>(BASE, { credentials: 'same-origin' });
}

/**
 * The newest part of a conversation that the server takes: at most 40
 * messages and 60,000 characters, starting with something the person
 * said. Older exchanges are left out whole, never half.
 */
export function withinLimits(messages: AiAssistantMessageDto[]): AiAssistantMessageDto[] {
	let from = Math.max(0, messages.length - MAX_MESSAGES);
	const size = (list: AiAssistantMessageDto[]) => list.reduce((n, m) => n + [...m.text].length, 0);
	while (
		from < messages.length - 1 &&
		(messages[from].role !== 'user' || size(messages.slice(from)) > MAX_CONVERSATION_CHARS)
	) {
		from++;
	}
	return messages.slice(from);
}

const EVENT_TYPES = new Set(['searching', 'listing', 'reading', 'answer', 'error']);

function eventOf(data: string): AiAssistantEventDto | null {
	try {
		const event: unknown = JSON.parse(data);
		if (
			typeof event === 'object' &&
			event !== null &&
			'type' in event &&
			typeof event.type === 'string' &&
			EVENT_TYPES.has(event.type)
		) {
			return event as AiAssistantEventDto;
		}
	} catch {
		// Not for us: a later server may send what this one does not know.
	}
	return null;
}

/**
 * Ask. `onEvent` gets what the assistant is doing and then one `answer`
 * or `error`; the promise resolves when the stream ends.
 *
 * @throws ApiError before anything was asked: `AiAssistantOff` (404),
 *   `AiAssistantBusy` (409), `AiAssistantBadConversation` (400),
 *   `RateLimited` (429). An `AbortError` when `signal` stops it.
 */
export async function askAiAssistant(
	messages: AiAssistantMessageDto[],
	onEvent: (event: AiAssistantEventDto) => void,
	signal?: AbortSignal
): Promise<void> {
	const res = await apiFetch(`${BASE}/ask`, {
		method: 'POST',
		credentials: 'same-origin',
		headers: {
			'Content-Type': 'application/json',
			Accept: 'text/event-stream',
			...getCsrfHeaders()
		},
		body: JSON.stringify({ messages: withinLimits(messages) }),
		signal
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	if (!res.body) return;

	// Server-sent events by hand: `EventSource` cannot POST. Events are
	// separated by an empty line; a line that starts with a colon keeps
	// the connection open and says nothing.
	const reader = res.body.getReader();
	const decoder = new TextDecoder();
	let pending = '';
	const deliver = (block: string) => {
		const data = block
			.split('\n')
			.filter((line) => line.startsWith('data:'))
			.map((line) => line.slice(5).replace(/^ /, ''))
			.join('\n');
		const event = data ? eventOf(data) : null;
		if (event) onEvent(event);
	};
	for (;;) {
		const { done, value } = await reader.read();
		pending += decoder.decode(value, { stream: !done }).replace(/\r\n/g, '\n');
		let end: number;
		while ((end = pending.indexOf('\n\n')) >= 0) {
			deliver(pending.slice(0, end));
			pending = pending.slice(end + 2);
		}
		if (done) break;
	}
	if (pending.trim()) deliver(pending);
}

/**
 * Where a source opens, as an address inside this web app, or `null`.
 * The server names its own address; only its path is followed, so that
 * nothing a model wrote can send the person elsewhere.
 */
export function sourcePath(source: AiAssistantSourceDto): string | null {
	try {
		const url = new URL(source.url, window.location.origin);
		if (url.protocol !== 'https:' && url.protocol !== 'http:') return null;
		return `${url.pathname}${url.search}`;
	} catch {
		return null;
	}
}

/** The organization's model (administrators). The key never comes back. */
export function fetchAiAssistantSettings(): Promise<AiAssistantSettingsDto> {
	return apiJson<AiAssistantSettingsDto>(SETTINGS, { credentials: 'same-origin' });
}

/**
 * Replace the organization's model (administrators). `api_key`: leave it
 * out to keep the stored key, `''` to remove it.
 */
export async function saveAiAssistantSettings(
	wanted: SetAiAssistantSettingsDto
): Promise<AiAssistantSettingsDto> {
	return (await send(SETTINGS, 'PUT', wanted)).json();
}

/** Whether the stored model answers (administrators). */
export async function testAiAssistant(): Promise<AiAssistantTestDto> {
	return (await send(`${SETTINGS}/test`, 'POST')).json();
}
