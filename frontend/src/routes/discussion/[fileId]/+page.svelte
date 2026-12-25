<script lang="ts">
	/**
	 * `/discussion/{fileId}`: a file opened onto its discussion.
	 *
	 * What a comment or suggestion notification links to. The file view
	 * routes need a folder the reader can browse, which a mention on a file
	 * shared by itself does not give; this page needs only the file, and
	 * opens the ordinary viewer with the discussion beside it. `?thread=`
	 * scrolls to a thread, `?suggestion=` opens a suggested edit.
	 *
	 * Closing goes back where the reader came from, or to their files when
	 * they arrived from outside (an e-mail, a bookmark).
	 */
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { getFile } from '$lib/api/endpoints/files';
	import type { FileItem } from '$lib/api/types';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import FileViewer from '$lib/components/FileViewer.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { t } from '$lib/i18n/index.svelte';

	const fileId = $derived(page.params.fileId ?? '');
	const threadId = $derived(page.url.searchParams.get('thread'));
	const suggestionId = $derived(page.url.searchParams.get('suggestion'));

	let file = $state<FileItem | null>(null);
	let problem = $state<string | null>(null);
	let open = $state(false);
	let discussion = $state(true);
	const loads = latestRequest();

	$effect(() => {
		const id = fileId;
		void load(id);
	});

	async function load(id: string) {
		const ctl = loads.next();
		file = null;
		problem = null;
		try {
			const f = await getFile(id);
			if (!loads.isCurrent(ctl)) return;
			file = f;
			discussion = true;
			open = true;
		} catch (e) {
			if (loads.isCurrent(ctl)) problem = errorMessage(e);
		}
	}

	// The viewer closed itself (✕ or Escape): leave the page.
	$effect(() => {
		if (file && !open) leave();
	});

	function leave() {
		if (history.length > 1) history.back();
		else void goto(resolve('/files'));
	}
</script>

<svelte:head>
	<title>{file?.name ?? t('comments.title', 'Discussion')}</title>
</svelte:head>

{#if problem}
	<EmptyState
		icon="exclamation-circle"
		title={t('comments.file_unavailable', 'This file is not available')}
		hint={problem}
		error
	/>
{:else if !file}
	<p class="discussion-page__loading">{t('common.loading', 'Loading…')}</p>
{:else}
	<FileViewer
		bind:open
		bind:discussion
		{file}
		focusThreadId={threadId}
		focusSuggestionId={suggestionId}
	/>
{/if}

<style>
	.discussion-page__loading {
		padding: 2rem;
		color: var(--color-text-muted);
	}
</style>
