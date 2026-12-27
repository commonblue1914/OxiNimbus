<script lang="ts">
	/**
	 * `/office/{fileId}`: a document in its Office editor, on its own page.
	 *
	 * What "Edit in new tab" opens, and the address an editor is given for
	 * the document (`HostEditUrl`, `HostViewUrl`): ONLYOFFICE sends the whole
	 * window here after it converted an old format, so this must work as a
	 * place to arrive at. `?action=view` or `convert`, `?editor=` an id.
	 *
	 * Closing goes to the folder the document is in, or to the reader's own
	 * files when only the document was shared with them. Not "back": what
	 * lies behind is often a page inside the editor.
	 */
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { getFile } from '$lib/api/endpoints/files';
	import { getFolder } from '$lib/api/endpoints/folders';
	import type { OfficeAction } from '$lib/api/endpoints/wopi';
	import type { FileItem } from '$lib/api/types';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import WopiEditor from '$lib/components/WopiEditor.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { t } from '$lib/i18n/index.svelte';

	const fileId = $derived(page.params.fileId ?? '');
	const action = $derived.by<OfficeAction>(() => {
		const asked = page.url.searchParams.get('action');
		return asked === 'view' || asked === 'convert' ? asked : 'edit';
	});
	const editor = $derived(page.url.searchParams.get('editor') ?? undefined);

	let file = $state<FileItem | null>(null);
	let problem = $state<string | null>(null);
	let open = $state(false);
	const loads = latestRequest();

	$effect(() => {
		void load(fileId);
	});

	async function load(id: string) {
		const ctl = loads.next();
		file = null;
		problem = null;
		open = false;
		try {
			const f = await getFile(id);
			if (!loads.isCurrent(ctl)) return;
			file = f;
			open = true;
		} catch (e) {
			if (loads.isCurrent(ctl)) problem = errorMessage(e);
		}
	}

	async function leave() {
		const folder = file?.folder_id;
		const readable = folder ? await getFolder(folder).catch(() => null) : null;
		void goto(readable ? resolve(`/files/${readable.id}`) : resolve('/files'));
	}
</script>

<svelte:head>
	<title>{file?.name ?? t('files.editor', 'Document editor')}</title>
</svelte:head>

{#if problem}
	<EmptyState
		icon="exclamation-circle"
		title={t('comments.file_unavailable', 'This file is not available')}
		hint={problem}
		error
	/>
{:else if !file}
	<p class="office-page__loading">{t('common.loading', 'Loading…')}</p>
{:else}
	<WopiEditor
		bind:open
		fileId={file.id}
		fileName={file.name}
		{action}
		{editor}
		onclose={() => void leave()}
	/>
{/if}

<style>
	.office-page__loading {
		padding: 2rem;
		color: var(--color-text-muted);
	}
</style>
