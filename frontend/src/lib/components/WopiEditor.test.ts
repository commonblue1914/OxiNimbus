import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/wopi', () => ({
	openOfficeSession: vi.fn(),
	fetchOfficeEditors: vi.fn(),
	// Real shape, not a stub returning undefined: the component feeds this
	// straight into the iframe `src`, so a bad value fails as a missing
	// editor rather than a type error.
	wopiHostPageUrl: (fileId: string, s: { access_token: string; action: string }) =>
		`/wopi/edit/${fileId}?access_token=${s.access_token}&action=${s.action}`
}));
vi.mock('$lib/utils/errors', () => ({ errorToast: vi.fn() }));
const { navigates } = vi.hoisted(() => ({ navigates: vi.fn() }));
vi.mock('$app/navigation', () => ({ beforeNavigate: navigates }));

import { fetchOfficeEditors, openOfficeSession } from '$lib/api/endpoints/wopi';
import { officeEditors } from '$lib/stores/officeEditors.svelte';
import { errorToast } from '$lib/utils/errors';
import { dialogs } from '$lib/stores/dialogs.svelte';
import { ui } from '$lib/stores/ui.svelte';
import DialogHost from './DialogHost.svelte';
import WopiEditor from './WopiEditor.svelte';

const opens = openOfficeSession as unknown as ReturnType<typeof vi.fn>;
const et = errorToast as unknown as ReturnType<typeof vi.fn>;

const session = (over: Record<string, unknown> = {}) => ({
	editor_url: 'https://collabora.test:9980/cool/word/edit?WOPISrc=x',
	access_token: 'tok',
	access_token_ttl: 9999,
	action: 'edit',
	editor: 'cool',
	can_convert: true,
	...over
});

beforeEach(() => {
	vi.clearAllMocks();
	officeEditors.reset();
	opens.mockResolvedValue(session());
	(fetchOfficeEditors as unknown as ReturnType<typeof vi.fn>).mockResolvedValue({
		enabled: true,
		new_documents: 'opendocument',
		editors: [
			{
				id: 'oo',
				name: 'ONLYOFFICE Docs',
				extensions: { doc: ['view', 'convert'], docx: ['edit'] }
			}
		]
	});
});

const theFrame = async () =>
	(await waitFor(() => screen.getByTestId('wopi-editor-frame'))) as HTMLIFrameElement;

/** What the host page passes on from the editor inside it. */
async function relay(message: unknown, from: Partial<MessageEventInit> = {}) {
	const frame = await theFrame();
	const { source = frame.contentWindow, ...rest } = from;
	const event = new MessageEvent('message', {
		origin: window.location.origin,
		data: JSON.stringify(message),
		...rest
	});
	// Set here: jsdom takes only a window of its own, not the one in `sent`.
	Object.defineProperty(event, 'source', { value: source });
	window.dispatchEvent(event);
}

it('opens, asks for a session, and frames OUR host page', async () => {
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'doc.docx', editor: 'oo' } });
	await waitFor(() =>
		expect(opens).toHaveBeenCalledWith('f1', { action: 'edit', editor: 'oo', lang: 'en' })
	);
	expect(screen.getByTestId('wopi-editor-dialog')).toBeTruthy();

	// The iframe must point at our own `/wopi/edit/{id}` host page, NOT at
	// the editor. The SPA used to POST the token form straight to
	// `editor_url`, which forced the shipped CSP to allow `form-action
	// https:` — any https origin could receive a token-bearing form, and a
	// cleartext editor was excluded outright. If someone reinstates the
	// direct POST, this assertion is what notices.
	const frame = await theFrame();
	expect(frame.getAttribute('src')).toBe('/wopi/edit/f1?access_token=tok&action=edit');
	expect(frame.getAttribute('src')).not.toContain('collabora.test');

	// MUST NOT be named `wopi_frame`. The host page's form targets that
	// name, and a navigable is named after the iframe containing it — so
	// if this element claims it, the host page's own context matches the
	// target and the editor loads HERE, under the SPA's
	// `frame-src 'self' blob:`, which blocks the cross-origin editor.
	// Symptom in production was Chrome's "this content is blocked" with
	// the host page's (correct) policy never consulted. Caught by hand on
	// a real deployment, not by any test — hence this pin.
	expect(frame.getAttribute('name')).not.toBe('wopi_frame');

	// The editor sits one frame further in and gets no more than this one
	// allows: without these two its PDF export and its print dialog do
	// nothing, silently.
	const sandbox = frame.getAttribute('sandbox')?.split(' ');
	expect(sandbox).toContain('allow-downloads');
	expect(sandbox).toContain('allow-modals');
});

/**
 * Where the frame is sent. jsdom does not navigate one: what the browser
 * does next, a blank page or a question that ends in "stay", is up to the
 * test.
 */
async function sent() {
	const frame = await theFrame();
	const real = frame.contentWindow!;
	const replace = vi.fn();
	const stand = new Proxy(real, {
		get: (on, key) => (key === 'location' ? { replace } : Reflect.get(on, key, on))
	});
	Object.defineProperty(frame, 'contentWindow', { value: stand });
	return { replace, blank: () => fireEvent.load(frame) };
}

it("closes on the editor's own close button", async () => {
	const onclose = vi.fn();
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx', onclose } });
	const { replace, blank } = await sent();
	await blank(); // The host page itself arriving closes nothing.
	await relay({ MessageId: 'App_LoadingStatus', Values: { Status: 'Document_Loaded' } });
	expect(replace).not.toHaveBeenCalled();
	await relay({ MessageId: 'UI_Close' });
	expect(replace).toHaveBeenCalledWith('about:blank');
	await blank();
	expect(onclose).toHaveBeenCalledOnce();
	expect(screen.queryByTestId('wopi-editor-dialog')).toBeNull();
});

// Pin: closing used to take the frame away at once. The editor inside was
// not asked, and words typed in the last second or two before it were lost
// in ONLYOFFICE without a trace. Seen with the real editor, tests/office.
it('stays open until the editor has let go', async () => {
	const onclose = vi.fn();
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx', onclose } });
	const { replace, blank } = await sent();
	await fireEvent.click(screen.getByTestId('wopi-editor-close-btn'));
	expect(replace).toHaveBeenCalledTimes(1);
	// The browser asks, and the answer is "stay": nothing arrives.
	expect(onclose).not.toHaveBeenCalled();
	expect(await theFrame()).toBeTruthy();

	await fireEvent.click(screen.getByTestId('wopi-editor-close-btn'));
	expect(replace).toHaveBeenCalledTimes(2);
	await blank();
	expect(onclose).toHaveBeenCalledOnce();
});

it("closes the document on the browser's Back, and stays on the page", async () => {
	const onclose = vi.fn();
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx', onclose } });
	const { replace, blank } = await sent();
	const [asked] = navigates.mock.lastCall as [(nav: { type: string; cancel: () => void }) => void];

	// Signed out, for one: the page goes, whatever is open.
	const cancel = vi.fn();
	asked({ type: 'goto', cancel });
	expect(cancel).not.toHaveBeenCalled();

	asked({ type: 'popstate', cancel });
	expect(cancel).toHaveBeenCalled();
	await waitFor(() => expect(replace).toHaveBeenCalledWith('about:blank'));
	await blank();
	expect(onclose).toHaveBeenCalledOnce();

	cancel.mockClear();
	asked({ type: 'popstate', cancel });
	expect(cancel).not.toHaveBeenCalled();
});

// Pin: ONLYOFFICE 10.0.0 now and then stays on its loading screen for good
// (tests/office, about one opening in forty), and nothing here said so.
it('says when the editor does not start, and sends for it again', async () => {
	vi.useFakeTimers({ shouldAdvanceTime: true });
	try {
		render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
		const { replace, blank } = await sent();
		await vi.advanceTimersByTimeAsync(19_000);
		expect(screen.queryByTestId('wopi-editor-slow')).toBeNull();
		await vi.advanceTimersByTimeAsync(2_000);
		expect(screen.getByRole('alert').textContent).toContain('hasn’t started');

		// Through the blank page, as when closing: it may have started after all.
		opens.mockResolvedValueOnce(session({ access_token: 'two' }));
		await fireEvent.click(screen.getByTestId('wopi-editor-again-btn'));
		expect(replace).toHaveBeenCalledWith('about:blank');
		expect(opens).toHaveBeenCalledTimes(1);
		await blank();
		await waitFor(async () =>
			expect((await theFrame()).getAttribute('src')).toContain('access_token=two')
		);
		expect(screen.queryByTestId('wopi-editor-slow')).toBeNull();

		// This time it does, and nothing is said any more.
		await relay({ MessageId: 'App_LoadingStatus', Values: { Status: 'Document_Loaded' } });
		await vi.advanceTimersByTimeAsync(60_000);
		expect(screen.queryByTestId('wopi-editor-slow')).toBeNull();
	} finally {
		vi.useRealTimers();
	}
});

it('shows the new name after a rename inside the editor', async () => {
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
	await relay({ MessageId: 'File_Rename', Values: { NewName: 'Report' } });
	await waitFor(() =>
		expect(screen.getByTestId('wopi-editor-dialog').getAttribute('aria-label')).toBe('Report.docx')
	);
});

// Collabora also tells of a rename this way, with the whole name.
it('shows the name the editor gives the document', async () => {
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
	await relay({ MessageId: 'Doc_Title', Values: { DocName: 'Plan.docx' } });
	await waitFor(() =>
		expect(screen.getByTestId('wopi-editor-dialog').getAttribute('aria-label')).toBe('Plan.docx')
	);
});

/** What this page says to the editor, through the host page. */
async function told() {
	const said = vi.fn();
	(await theFrame()).contentWindow!.postMessage = said;
	return () =>
		said.mock.calls.map(([message, origin]) => {
			// Our own host page only: it knows where the editor is.
			expect(origin).toBe(window.location.origin);
			const { MessageId, Values } = JSON.parse(message as string);
			return { MessageId, Values };
		});
}

// Pin: "Save As" in Collabora did nothing at all. It leaves the name to the
// page around it, and does not listen to that page before
// Host_PostmessageReady.
it('asks for the name of a copy and tells the editor', async () => {
	render(DialogHost);
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'Plan.v2.docx' } });
	const messages = await told();
	await relay({ MessageId: 'App_LoadingStatus', Values: { Status: 'Frame_Ready' } });
	expect(messages()).toEqual([{ MessageId: 'Host_PostmessageReady', Values: {} }]);

	await relay({ MessageId: 'UI_SaveAs', Values: { format: 'pdf' } });
	await waitFor(() => expect(dialogs.current?.opts).toMatchObject({ defaultValue: 'Plan.v2.pdf' }));
	await dialogs.resolve(' Minutes.pdf ');
	await waitFor(() =>
		expect(messages()[1]).toEqual({
			MessageId: 'Action_SaveAs',
			Values: { Filename: 'Minutes.pdf', Notify: true }
		})
	);

	// Cancelled: nothing is said.
	await relay({ MessageId: 'UI_SaveAs' });
	await waitFor(() =>
		expect(dialogs.current?.opts).toMatchObject({ defaultValue: 'Plan.v2.docx' })
	);
	dialogs.cancel();
	await new Promise((r) => setTimeout(r, 10));
	expect(messages()).toHaveLength(2);
});

// Pin: both dialogs hear the key on `window`. Escape on the question for a
// name used to close the document behind it too.
it('keeps the document open when Escape closes the question over it', async () => {
	render(DialogHost);
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
	const { replace } = await sent();
	await relay({ MessageId: 'UI_SaveAs' });
	const name = await screen.findByRole('textbox');
	await fireEvent.keyDown(name, { key: 'Escape' });
	await waitFor(() => expect(dialogs.current).toBeNull());
	expect(replace).not.toHaveBeenCalled();

	await fireEvent.keyDown(screen.getByTestId('wopi-editor-close-btn'), { key: 'Escape' });
	expect(replace).toHaveBeenCalled();
});

it('says where a copy went, and nothing about an ordinary save', async () => {
	const notify = vi.spyOn(ui, 'notify');
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
	await relay({ MessageId: 'Action_Save_Resp', Values: { success: true } });
	expect(notify).not.toHaveBeenCalled();
	await relay({
		MessageId: 'Action_Save_Resp',
		Values: { success: true, fileName: 'Minutes.docx' }
	});
	expect(notify).toHaveBeenCalledWith('Saved as Minutes.docx', 'success');
});

// `onMessage` used to act on a message from ANY origin — `window` receives
// postMessage from anything that can reach it (an opener, any frame), so a
// hostile page could close the editor out from under the user mid-edit.
//
// Pins the guard, not just "the handler runs": each UI_Close below is
// byte-identical to the one the close test acts on — only where it comes from
// differs. Both halves count: another frame of ours is our origin too, and
// our frame may have been navigated away.
it('ignores a message that is not from our host page in our frame', async () => {
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx' } });
	const { replace } = await sent();
	await relay({ MessageId: 'UI_Close' }, { origin: 'https://collabora.test:9980' });
	await relay({ MessageId: 'UI_Close' }, { source: window });
	// Give the handler a turn; it must have done nothing.
	await new Promise((r) => setTimeout(r, 10));
	expect(replace).not.toHaveBeenCalled();
	expect(screen.getByTestId('wopi-editor-dialog')).toBeTruthy();
});

it('offers a copy to edit when an old format opened to read', async () => {
	opens.mockResolvedValueOnce(session({ action: 'view', editor: 'oo' }));
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'letter.doc' } });
	opens.mockResolvedValueOnce(session({ action: 'convert', editor: 'oo', access_token: 'two' }));
	await fireEvent.click(await screen.findByTestId('wopi-editor-convert-btn'));
	await waitFor(() =>
		expect(opens).toHaveBeenLastCalledWith('f1', { action: 'convert', editor: 'oo', lang: 'en' })
	);
	await waitFor(async () =>
		expect((await theFrame()).getAttribute('src')).toBe(
			'/wopi/edit/f1?access_token=two&action=convert'
		)
	);
	expect(screen.queryByTestId('wopi-editor-convert-btn')).toBeNull();
});

// The button asked for a copy, the server answered with the same read-only
// document, and nothing said why.
it('does not offer it to someone who may not store one', async () => {
	opens.mockResolvedValueOnce(session({ action: 'view', editor: 'oo', can_convert: false }));
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'letter.doc' } });
	await theFrame();
	await officeEditors.ensure();
	expect(screen.queryByTestId('wopi-editor-convert-btn')).toBeNull();
});

it('does not offer it for a document that is being edited', async () => {
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'letter.doc' } });
	await theFrame();
	await officeEditors.ensure();
	expect(screen.queryByTestId('wopi-editor-convert-btn')).toBeNull();
});

it('reports a load failure via errorToast', async () => {
	opens.mockRejectedValue(new Error('no wopi host'));
	const onclose = vi.fn();
	render(WopiEditor, { props: { open: true, fileId: 'f1', fileName: 'd.docx', onclose } });
	await waitFor(() => expect(et).toHaveBeenCalled());
	expect(onclose).toHaveBeenCalled();
});

it('does not load when closed', () => {
	render(WopiEditor, { props: { open: false, fileId: 'f1', fileName: 'd.docx' } });
	expect(opens).not.toHaveBeenCalled();
});
