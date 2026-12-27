import { it, expect, vi, beforeEach } from 'vitest';
// Keep the real `ApiError` + `apiErrorFromResponse` so wopi's
// post-sweep `throw await apiErrorFromResponse(res)` wires correctly;
// the test's error-mock fakes the Response surface the helper reads.
vi.mock('$lib/api/client', async () => {
	const actual = await vi.importActual<typeof import('$lib/api/client')>('$lib/api/client');
	return { ...actual, apiFetch: vi.fn(), apiJson: vi.fn() };
});
import { apiFetch } from '$lib/api/client';
import { openOfficeSession, saveOfficeSettings, wopiHostPageUrl } from './wopi';
const af = apiFetch as unknown as ReturnType<typeof vi.fn>;
beforeEach(() => vi.clearAllMocks());

const params = (url: string) => new URL(url, 'http://localhost').searchParams;

it('asks for a file, an editor, a mode and a language', async () => {
	af.mockResolvedValue({ ok: true, json: async () => ({ editor_url: 'https://e/edit' }) });
	const opened = await openOfficeSession('f1', { action: 'view', editor: 'oo', lang: 'de' });
	expect(opened.editor_url).toBe('https://e/edit');
	const asked = params(af.mock.calls[0][0] as string);
	expect(Object.fromEntries(asked)).toEqual({
		file_id: 'f1',
		action: 'view',
		editor: 'oo',
		lang: 'de'
	});
});

// Without a choice the server takes the organization's default; naming none
// must not become naming an empty one, which no editor has.
it('leaves the editor out when nobody chose one', async () => {
	af.mockResolvedValue({ ok: true, json: async () => ({}) });
	await openOfficeSession('f1');
	const asked = params(af.mock.calls[0][0] as string);
	expect(asked.get('action')).toBe('edit');
	expect(asked.has('editor')).toBe(false);
	expect(asked.has('lang')).toBe(false);
});

// The reason a document did not open is the `error_type`: the person is told
// whether to wait, or to ask an administrator.
it('keeps the reason of a refusal', async () => {
	const base = {
		ok: false,
		status: 503,
		statusText: '',
		url: '/mock',
		json: async () => ({ error_type: 'OfficeEditorUnreachable', message: 'no answer' })
	};
	af.mockResolvedValue({ ...base, clone: () => base });
	await expect(openOfficeSession('f1')).rejects.toMatchObject({
		name: 'ApiError',
		status: 503,
		errorType: 'OfficeEditorUnreachable'
	});
});

// The host page opens what the server settled on. Until M4 the mode was not
// passed on and the page took "edit" for every document, so one opened to
// read came up in the editor's editing address.
it('hands the host page the token and the mode the server settled on', () => {
	const url = wopiHostPageUrl('f/1', { access_token: 'a+b', action: 'view' }, 'pt-BR');
	expect(url.startsWith('/wopi/edit/f%2F1?')).toBe(true);
	expect(Object.fromEntries(params(url))).toEqual({
		access_token: 'a+b',
		action: 'view',
		lang: 'pt-BR'
	});
});

it('sends the whole choice when an administrator changes it', async () => {
	af.mockResolvedValue({ ok: true, json: async () => ({ enabled: true }) });
	const wanted = {
		enabled: true,
		allowed_editors: null,
		default_editor: 'oo',
		new_documents: 'microsoft' as const
	};
	await saveOfficeSettings(wanted);
	const [url, init] = af.mock.calls[0] as [string, RequestInit];
	expect(url).toBe('/api/admin/tenant/office-editing');
	expect(init.method).toBe('PUT');
	expect(JSON.parse(init.body as string)).toEqual(wanted);
});
