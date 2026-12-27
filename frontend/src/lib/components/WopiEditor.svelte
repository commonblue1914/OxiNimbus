<script lang="ts">
	import { untrack } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { dialogs, promptDialog } from '$lib/stores/dialogs.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { errorToast } from '$lib/utils/errors';
	import {
		openOfficeSession,
		wopiHostPageUrl,
		type EditorUrlResponse,
		type OfficeAction
	} from '$lib/api/endpoints/wopi';
	import Icon from '$lib/icons/Icon.svelte';
	import { i18n, t } from '$lib/i18n/index.svelte';
	import { officeEditors } from '$lib/stores/officeEditors.svelte';

	interface Props {
		open: boolean;
		fileId: string | null;
		fileName: string;
		action?: OfficeAction;
		/** An editor's id. Without: the organization's default. */
		editor?: string;
		onclose?: () => void;
	}

	let {
		open = $bindable(false),
		fileId,
		fileName,
		action = 'edit',
		editor,
		onclose
	}: Props = $props();

	/// `/wopi/edit/{id}?access_token=…` — OUR origin. The editor
	/// handshake (a cross-origin form POST carrying the access token) now
	/// happens inside that server-rendered page rather than here.
	///
	/// Why it moved: the POST target is operator config
	/// (`OXICLOUD_WOPI_DISCOVERY_URL`), unknowable when this bundle is
	/// built, and the SPA's CSP is a build-time `<meta>`. The only way
	/// for the SPA to post there was to allow a whole SCHEME
	/// (`form-action https:`) — which excluded a cleartext editor
	/// outright and let ANY https origin receive a token-bearing form.
	/// The host page emits its own CSP naming the one real origin, so
	/// `form-action` here is back to `'self'`.
	///
	/// The host page is also the stricter path on its own merits: it
	/// re-verifies permission and re-mints the token from the CALLER's
	/// live `Update` right, instead of trusting the `can_write` flag in
	/// the token it was handed.
	let hostPageUrl = $state('');
	let frame = $state<HTMLIFrameElement | null>(null);
	let dialogEl = $state<HTMLElement | null>(null);
	let loading = $state(false);
	/** What the server settled on, which may be less than was asked for. */
	let session = $state.raw<EditorUrlResponse | null>(null);
	/** "Edit a copy" was pressed: opens in place of what the host asked. */
	let converting = $state<string | null>(null);
	/** Its name since a rename inside the editor. */
	let renamedTo = $state<string | null>(null);
	const title = $derived(renamedTo ?? fileName);

	/** Who can turn a document that opened read-only into one to edit. */
	const converter = $derived(
		session?.action === 'view' && session.can_convert
			? officeEditors.able(fileName, 'convert')[0]
			: undefined
	);

	/** The frame has been told to go; its next page is the blank one. */
	let leaving: 'close' | 'again' | null = null;

	/** Whether the editor has said anything since it was sent for. */
	let started = $state(false);
	/** It has had its time and has not. */
	let slow = $state(false);
	/** How often it was sent for once more. */
	let attempt = $state(0);
	const START_WITHIN = 20_000;

	/**
	 * Leaves by sending the frame to a blank page, not by taking it away.
	 * ONLYOFFICE keeps what was typed for a second or two before it sends it,
	 * and with saving on its own switched off until Save is pressed. A frame
	 * that is taken away loses that without a word. One that is sent
	 * elsewhere is asked first, like a tab that is closed: the browser puts
	 * the question, and who chooses to stay is back in the document.
	 */
	function close() {
		if (!frame?.contentWindow) return shut();
		leaving = 'close';
		frame.contentWindow.location.replace('about:blank');
	}

	/** Leaves the same way, in case it did start and only said nothing. */
	function again() {
		if (!frame?.contentWindow) return;
		leaving = 'again';
		frame.contentWindow.location.replace('about:blank');
	}

	function shut() {
		leaving = null;
		open = false;
		hostPageUrl = '';
		onclose?.();
	}

	// The browser's Back would take the frame away along with the page.
	// It closes the document instead, which asks when there is a reason to.
	beforeNavigate((nav) => {
		if (!open || !frame || nav.type !== 'popstate') return;
		nav.cancel();
		setTimeout(close);
	});

	function onKeydown(e: KeyboardEvent) {
		if (!open || e.key !== 'Escape') return;
		// "Save a copy as" asks over this one and has the key first. Its own
		// listener may already have closed it, so the target counts too.
		const asked = (e.target as Partial<Element> | null)?.closest?.('[aria-modal="true"]');
		if (dialogs.current || (asked && asked !== dialogEl)) return;
		close();
	}

	/** Says something to the editor; the host page passes it on. */
	function tell(message: string, values: Record<string, unknown> = {}) {
		frame?.contentWindow?.postMessage(
			JSON.stringify({ MessageId: message, SendTime: Date.now(), Values: values }),
			window.location.origin
		);
	}

	/**
	 * Collabora leaves the name of a copy to the page around it and, until
	 * that answers, its "Save As" does nothing. `format` comes with the
	 * entries under "Export As".
	 */
	async function saveAs(format?: string) {
		const dot = title.lastIndexOf('.');
		const stem = dot > 0 ? title.slice(0, dot) : title;
		const extension = format ?? (dot > 0 ? title.slice(dot + 1) : '');
		const name = await promptDialog({
			title: t('files.save_as', 'Save a copy as'),
			defaultValue: extension ? `${stem}.${extension}` : stem,
			selectOnOpen: 'name',
			confirmText: t('common.save', 'Save')
		});
		if (name?.trim()) tell('Action_SaveAs', { Filename: name.trim(), Notify: true });
	}

	// The editor's status messages (Collabora / OnlyOffice WOPI protocol):
	// the spinner goes once it is up, its own close button closes this
	// dialog, and a rename shows here too.
	function onMessage(e: MessageEvent) {
		if (!open) return;
		// `window` receives postMessage from anything that can reach it (an
		// opener, any frame), so the SOURCE is checked before parsing: only
		// our own host page, in our own frame. An editor posts to the page
		// that frames it, which is the host page; that page checks the
		// editor's window and origin and passes the message on. Until M4
		// this handler waited for the editor's own origin, which can never
		// reach this window, so the editor's close button did nothing.
		if (!frame || e.source !== frame.contentWindow || e.origin !== window.location.origin) return;
		started = true;
		let data: Record<string, unknown>;
		try {
			data = JSON.parse(typeof e.data === 'string' ? e.data : '') as Record<string, unknown>;
		} catch {
			return; // not a JSON message — ignore
		}
		const values = (data.Values ?? {}) as {
			Status?: string;
			NewName?: string;
			DocName?: string;
			format?: string;
			success?: boolean;
			fileName?: string;
		};
		switch (String(data.MessageId ?? data.messageId ?? '')) {
			case 'UI_Close':
			case 'close':
				close();
				break;
			case 'App_LoadingStatus':
				if (values.Status === 'Document_Loaded' || values.Status === 'Frame_Ready') {
					loading = false;
				}
				// Until told this, an editor ignores what a page says to it.
				if (values.Status === 'Frame_Ready') tell('Host_PostmessageReady');
				break;
			case 'UI_SaveAs':
				void saveAs(values.format);
				break;
			case 'Action_Save_Resp':
				// Answers every save; only a copy has a name to tell.
				if (values.success && values.fileName) {
					ui.notify(t('files.saved_as', { name: values.fileName }, 'Saved as {{name}}'), 'success');
				}
				break;
			case 'File_Rename':
				if (values.NewName) {
					// The protocol leaves the extension out of it.
					const extension = fileName.slice(fileName.lastIndexOf('.'));
					renamedTo = values.NewName.endsWith(extension)
						? values.NewName
						: values.NewName + extension;
				}
				break;
			case 'Doc_Title':
				// How Collabora tells of a rename: the whole name, also when
				// it opens the document.
				if (values.DocName) renamedTo = values.DocName;
				break;
		}
	}

	$effect(() => {
		if (!open) return;
		ui.covered = true;
		return () => {
			ui.covered = false;
		};
	});

	// A new document, or this one closed: nothing is left of the last one.
	$effect(() => {
		if (open && fileId) void officeEditors.ensure();
		return () => {
			converting = null;
			renamedTo = null;
		};
	});

	// When opened, fetch a WOPI access token and point the iframe at our
	// own host page, which performs the editor POST handshake itself.
	$effect(() => {
		if (!open || !fileId) return;
		const id = fileId;
		const wanted = converting
			? { action: 'convert' as const, editor: converting }
			: { action, editor };
		// Changing the language must not reload a document being edited.
		const lang = untrack(() => i18n.locale);
		void attempt;
		let current = true;
		leaving = null;
		started = false;
		loading = true;
		hostPageUrl = '';
		session = null;
		openOfficeSession(id, { ...wanted, lang })
			.then((opened) => {
				if (!current) return;
				session = opened;
				hostPageUrl = wopiHostPageUrl(id, opened, lang);
			})
			.catch((e) => {
				if (!current) return;
				errorToast(e);
				shut();
			})
			.finally(() => {
				if (current) loading = false;
			});
		return () => {
			current = false;
		};
	});

	// ONLYOFFICE 10.0.0 stays on its loading screen about once in forty times:
	// two of its scripts arrive in the wrong order. An editor that is not there
	// or may not be shown here says nothing either. All a person sees is an
	// empty page, so ours says it and offers what helps.
	$effect(() => {
		slow = false;
		if (!hostPageUrl || started) return;
		const timer = setTimeout(() => (slow = true), START_WITHIN);
		return () => clearTimeout(timer);
	});
</script>

<svelte:window onkeydown={onKeydown} onmessage={onMessage} />

{#if open}
	<div
		bind:this={dialogEl}
		class="wopi"
		role="dialog"
		data-testid="wopi-editor-dialog"
		aria-modal="true"
		aria-label={title}
	>
		<header class="wopi__bar">
			<span class="wopi__title">{title}</span>
			{#if converter}
				{@const by = converter}
				<button
					class="btn btn-secondary btn-sm wopi__convert"
					data-testid="wopi-editor-convert-btn"
					title={t(
						'files.edit_copy_hint',
						'Makes a copy in a current format next to this file and opens it for editing'
					)}
					onclick={() => (converting = by.id)}
				>
					<Icon name="pen" />
					{t('files.edit_copy', 'Edit a copy')}
				</button>
			{/if}
			<button
				class="wopi__close"
				data-testid="wopi-editor-close-btn"
				aria-label={t('common.close', 'Close')}
				onclick={close}
			>
				<Icon name="times" />
			</button>
		</header>
		{#if slow}
			<div class="wopi__slow" role="alert" data-testid="wopi-editor-slow">
				<span>{t('files.editor_slow', 'The editor hasn’t started yet.')}</span>
				<button
					class="btn btn-secondary btn-sm"
					data-testid="wopi-editor-again-btn"
					onclick={again}
				>
					{t('common.retry', 'Try Again')}
				</button>
			</div>
		{/if}
		<div class="wopi__frame-wrap">
			{#if loading}
				<p class="wopi__status">{t('common.loading', 'Loading…')}</p>
			{/if}
			{#if hostPageUrl}
				<!--
					DELIBERATELY UNNAMED. It used to be `name="wopi_frame"`,
					because the SPA itself posted the token form into it. The
					host page now does that POST, and its own form says
					`target="wopi_frame"` — so if this element carries that
					name too, the host page's browsing context IS "wopi_frame"
					(a navigable is named after the iframe containing it) and
					the target can resolve to the host page itself instead of
					its child. The editor then loads in THIS frame, where the
					SPA's `frame-src 'self' blob:` blocks it: "this content is
					blocked", with the host page's correct policy never
					consulted.
					Nothing targets this frame, so the fix is to have no name.
				-->
				<!--
					What the sandbox refuses here is refused in the editor two
					frames down: `allow-downloads` is its export to PDF,
					`allow-modals` its print dialog.
				-->
				<iframe
					bind:this={frame}
					src={hostPageUrl}
					onload={() => {
						if (leaving === 'close') shut();
						else if (leaving === 'again') attempt++;
					}}
					title={t('files.editor', 'Document editor')}
					class="wopi__frame"
					data-testid="wopi-editor-frame"
					allow="fullscreen; clipboard-read; clipboard-write"
					allowfullscreen
					sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-top-navigation allow-popups-to-escape-sandbox allow-downloads allow-modals"
				></iframe>
			{/if}
		</div>
	</div>
{/if}

<style>
	.wopi {
		position: fixed;
		inset: 0;
		/* Over the page and its viewer, under the dialogs (1050): "Save as" asks here. */
		z-index: 1040;
		display: flex;
		flex-direction: column;
		background: var(--color-bg-base, var(--color-bg-surface));
	}

	.wopi__bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		height: 40px;
		padding: 0 1rem;
		background: var(--color-bg-elevated, var(--color-bg-surface));
		border-bottom: 1px solid var(--color-border);
		color: var(--color-text-heading);
	}

	.wopi__title {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.wopi__convert {
		flex: none;
		margin-left: auto;
	}

	.wopi__close {
		background: none;
		border: none;
		color: var(--color-text);
		cursor: pointer;
		font-size: 1.1rem;
	}

	.wopi__slow {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: center;
		gap: 0.5rem 0.75rem;
		padding: 0.5rem 1rem;
		border-bottom: 1px solid var(--color-border);
		color: var(--color-text);
	}

	.wopi__frame-wrap {
		position: relative;
		flex: 1;
	}

	.wopi__frame {
		width: 100%;
		height: 100%;
		border: none;
	}

	.wopi__status {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		color: var(--color-text-muted);
	}
</style>
