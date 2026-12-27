/**
 * Office editors (Collabora Online, ONLYOFFICE Docs) over WOPI.
 *
 * `fetchOfficeEditors` says which editors the caller's organization uses and
 * what each opens; read it through the `officeEditors` store. A document is
 * opened in two steps: `openOfficeSession` picks the editor and mints a token
 * for this person and this file, and [`wopiHostPageUrl`] is the page on our
 * own origin that hands that token to the editor. See `WopiEditor.svelte` for
 * why the SPA does not do that itself.
 *
 * Design: `docs/architecture/office-editors.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import { withBase } from '$lib/utils/appPath';
import type {
	EditorUrlResponse,
	NewDocumentFormat,
	OfficeEditorDto,
	OfficeEditorsDto,
	OfficeSettingsDto,
	ServerEditorDto,
	SetOfficeSettingsDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	EditorUrlResponse,
	NewDocumentFormat,
	OfficeEditorDto,
	OfficeEditorsDto,
	OfficeSettingsDto,
	ServerEditorDto,
	SetOfficeSettingsDto
};

/**
 * What to open a document for. `convert` makes an editable copy of an old
 * format (.doc) and leaves the original alone.
 */
export type OfficeAction = 'edit' | 'view' | 'convert';

/** The editors of the caller's organization, its default first. */
export function fetchOfficeEditors(): Promise<OfficeEditorsDto> {
	return apiJson<OfficeEditorsDto>('/api/office-editing', { credentials: 'same-origin' });
}

export interface OfficeSessionOptions {
	action?: OfficeAction;
	/** An editor's `id`. Without: the organization's default. */
	editor?: string;
	/** BCP 47. Without: the editor's own default. */
	lang?: string;
}

/**
 * Open a document in an editor. The answer's `action` and `editor` are what
 * the server settled on: `view` where the caller may not write, and the
 * editor somebody already has the document open in, whichever was asked for.
 */
export async function openOfficeSession(
	fileId: string,
	{ action = 'edit', editor, lang }: OfficeSessionOptions = {}
): Promise<EditorUrlResponse> {
	const query = new URLSearchParams({ file_id: fileId, action });
	if (editor) query.set('editor', editor);
	if (lang) query.set('lang', lang);
	const res = await apiFetch(`/api/wopi/editor-url?${query}`, { credentials: 'same-origin' });
	if (!res.ok) throw await apiErrorFromResponse(res);
	return (await res.json()) as EditorUrlResponse;
}

/**
 * URL of the server-rendered page an editor runs in, on OUR origin.
 *
 * The page validates the token, asks again what the caller may do, mints a
 * token of its own from that, and then POSTs to the editor under a CSP that
 * names the editor's origin: the one place that value is known, since it comes
 * from operator config and the SPA's policy is baked at build time.
 */
export function wopiHostPageUrl(
	fileId: string,
	session: Pick<EditorUrlResponse, 'access_token' | 'action'>,
	lang?: string
): string {
	const query = new URLSearchParams({
		access_token: session.access_token,
		action: session.action
	});
	if (lang) query.set('lang', lang);
	return withBase(`/wopi/edit/${encodeURIComponent(fileId)}?${query}`);
}

/** The organization's choice, with the server's editors (administrators). */
export function fetchOfficeSettings(): Promise<OfficeSettingsDto> {
	return apiJson<OfficeSettingsDto>('/api/admin/tenant/office-editing', {
		credentials: 'same-origin'
	});
}

/** Replace the organization's choice (administrators). */
export async function saveOfficeSettings(wanted: SetOfficeSettingsDto): Promise<OfficeSettingsDto> {
	const res = await apiFetch('/api/admin/tenant/office-editing', {
		method: 'PUT',
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: JSON.stringify(wanted)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return (await res.json()) as OfficeSettingsDto;
}
