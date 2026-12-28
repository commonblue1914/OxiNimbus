/**
 * The AI connector (`/api/ai-connector`): the AI apps that can read the
 * caller's files, an app that asks to be let in, and the organization's
 * choice (`/api/admin/tenant/ai-connector`).
 *
 * The apps themselves never come here: they call `/mcp` and `/oauth/*`.
 * Design: `docs/architecture/ai-connector.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import type {
	AiConnectionDto,
	AiConnectorDto,
	AiConnectorSettingsDto,
	AiSignInAnswerDto,
	AiSignInRequestDto,
	CreatedAiKeyDto,
	NewAiKeyDto,
	SetAiConnectorSettingsDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	AiConnectionDto,
	AiConnectorDto,
	AiConnectorSettingsDto,
	AiSignInRequestDto,
	CreatedAiKeyDto,
	NewAiKeyDto,
	SetAiConnectorSettingsDto
};

const BASE = '/api/ai-connector';
const SETTINGS = '/api/admin/tenant/ai-connector';

/** The host name that stands for an app on the person's own computer. */
export const THIS_COMPUTER = 'localhost';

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

/** Whether, and at which address, the caller can connect an AI app. */
export function fetchAiConnector(): Promise<AiConnectorDto> {
	return apiJson<AiConnectorDto>(BASE, { credentials: 'same-origin' });
}

/** The caller's connected apps and keys, newest first. */
export function fetchAiConnections(): Promise<AiConnectionDto[]> {
	return apiJson<AiConnectionDto[]>(`${BASE}/connections`, { credentials: 'same-origin' });
}

/** End one. Its key or tokens stop working at once. */
export async function disconnectAiApp(id: string): Promise<void> {
	await send(`${BASE}/connections/${encodeURIComponent(id)}`, 'DELETE');
}

/** Make a connection key. The answer is the only time it can be seen. */
export async function createAiKey(wanted: NewAiKeyDto): Promise<CreatedAiKeyDto> {
	return (await send(`${BASE}/keys`, 'POST', wanted)).json();
}

const requestUrl = (flow: string) => `${BASE}/requests/${encodeURIComponent(flow)}`;

/**
 * Which app asks. The refusals to tell apart are the error's `errorType`:
 * `AiConnectorOff`, `AiRequestGone`, `AiRequestOtherBrowser`,
 * `AiAppNotAllowed`, `AiAppUnreadable`.
 */
export function fetchAiSignInRequest(flow: string): Promise<AiSignInRequestDto> {
	return apiJson<AiSignInRequestDto>(requestUrl(flow), { credentials: 'same-origin' });
}

/**
 * Answer an app that asks. Returns the address that takes the answer to
 * it, which is where the browser has to go next.
 *
 * @throws ApiError as [`fetchAiSignInRequest`], and `AiTooManyConnections`
 *   for a yes.
 */
export async function answerAiSignInRequest(flow: string, allow: boolean): Promise<string> {
	const res = await send(`${requestUrl(flow)}/${allow ? 'approve' : 'deny'}`, 'POST');
	const { redirect_to } = (await res.json()) as AiSignInAnswerDto;
	// The server only ever answers with these two. Checked again because
	// the browser is about to follow it: a `javascript:` address would run
	// here, as the person who just said yes.
	const { protocol } = new URL(redirect_to);
	if (protocol !== 'https:' && protocol !== 'http:') {
		throw new Error(`refusing to follow a ${protocol} address`);
	}
	return redirect_to;
}

/** What the organization allows AI apps (administrators). */
export function fetchAiConnectorSettings(): Promise<AiConnectorSettingsDto> {
	return apiJson<AiConnectorSettingsDto>(SETTINGS, { credentials: 'same-origin' });
}

/** Replace what the organization allows (administrators). */
export async function saveAiConnectorSettings(
	wanted: SetAiConnectorSettingsDto
): Promise<AiConnectorSettingsDto> {
	return (await send(SETTINGS, 'PUT', wanted)).json();
}
