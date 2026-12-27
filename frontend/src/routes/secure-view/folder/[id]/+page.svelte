<script lang="ts">
	/**
	 * Secure viewer for a folder shared view-only: its sub-folders and
	 * files, each opening in the secure viewer. The listing comes from
	 * `GET /api/secure-view/folders/{id}`, which carries names, sizes and
	 * dates but nothing that leads to the bytes (no hash, no download link).
	 * Design: `docs/architecture/secure-view.md`.
	 */
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Banner from '$lib/components/Banner.svelte';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { listSecureFolder, type SecureViewFolderDto } from '$lib/api/endpoints/secureView';
	import { secureViewProblem } from '$lib/utils/secureView';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { fileIconKindClass, formatDate, iconNameFor } from '$lib/utils/display';
	import { formatBytes } from '$lib/utils/format';
	import { t } from '$lib/i18n/index.svelte';

	const id = $derived(page.params.id ?? '');

	let folder = $state<SecureViewFolderDto | null>(null);
	let problem = $state<{ title: string; hint: string } | null>(null);
	let loading = $state(true);
	const loads = latestRequest();

	$effect(() => {
		const current = id;
		void load(current);
	});

	async function load(folderId: string) {
		const ctl = loads.next();
		loading = true;
		problem = null;
		folder = null;
		try {
			const dto = await listSecureFolder(folderId);
			if (!loads.isCurrent(ctl)) return;
			folder = dto;
		} catch (e) {
			if (!loads.isCurrent(ctl)) return;
			problem = secureViewProblem(e);
		} finally {
			if (loads.isCurrent(ctl)) loading = false;
		}
	}

	function back() {
		if (history.length > 1) history.back();
		else void goto(resolve('/shared-with-me'));
	}
</script>

<svelte:head
	><title>{folder?.name ?? t('secure_view.title', 'Secure view')} · OxiNimbus</title></svelte:head
>

<ContentSection title={folder?.name ?? t('secure_view.title', 'Secure view')}>
	{#snippet actions()}
		<Button icon="arrow-left" small data-testid="secure-view-back-btn" onclick={back}>
			{t('common.back', 'Back')}
		</Button>
	{/snippet}

	<div class="secure-folder" data-testid="secure-view-folder">
		{#if loading}
			<p class="secure-folder__status">{t('common.loading', 'Loading…')}</p>
		{:else if problem}
			<EmptyState icon="eye-slash" title={problem.title} hint={problem.hint} error />
		{:else if folder}
			<Banner
				icon="shield-alt"
				title={t('secure_view.banner_title', 'View only')}
				body={t(
					'secure_view.folder_banner_body',
					'Files here open as pictures with your name, email and the time on each page. Downloading, syncing and editing are turned off.'
				)}
				testid="secure-view-banner"
			/>
			{#if folder.folders.length === 0 && folder.files.length === 0}
				<EmptyState icon="folder-open" title={t('secure_view.empty', 'This folder is empty')} />
			{:else}
				<ul class="secure-folder__list">
					{#each folder.folders as sub (sub.id)}
						<li class="secure-folder__row">
							<a
								class="secure-folder__link"
								href={resolve(`/secure-view/folder/${sub.id}`)}
								data-testid={`secure-view-folder-${sub.id}`}
							>
								<span class="file-icon file-icon--row file-icon--folder"
									><Icon name="folder" /></span
								>
								<span class="secure-folder__name">{sub.name}</span>
							</a>
						</li>
					{/each}
					{#each folder.files as f (f.id)}
						{@const icon = iconNameFor(f.name, f.mime_type)}
						<li class="secure-folder__row">
							{#if f.kind}
								<a
									class="secure-folder__link"
									href={resolve(`/secure-view/file/${f.id}`)}
									data-testid={`secure-view-file-${f.id}`}
								>
									<span class="file-icon file-icon--row {fileIconKindClass(icon)}"
										><Icon name={icon} /></span
									>
									<span class="secure-folder__name">{f.name}</span>
									<span class="secure-folder__meta">{formatBytes(f.size)}</span>
									<span class="secure-folder__meta">{formatDate(f.modified_at)}</span>
								</a>
							{:else}
								<!-- Listed so the person knows it is there, but not a link:
								     secure view has no way to draw it. -->
								<div
									class="secure-folder__link secure-folder__link--off"
									data-testid={`secure-view-file-${f.id}`}
									title={t(
										'secure_view.cannot_show_hint',
										'Secure view shows PDFs, pictures and, where your organization has an editor for them, Office files. Ask the person who shared it for a PDF.'
									)}
								>
									<span class="file-icon file-icon--row {fileIconKindClass(icon)}"
										><Icon name={icon} /></span
									>
									<span class="secure-folder__name">{f.name}</span>
									<span class="secure-folder__meta"
										>{t('secure_view.not_viewable', "Can't be shown")}</span
									>
									<span class="secure-folder__meta">{formatDate(f.modified_at)}</span>
								</div>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		{/if}
	</div>
</ContentSection>

<style>
	.secure-folder {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		max-width: 60rem;
		width: 100%;
		margin: 0 auto;
		padding: var(--space-4) 0;
	}

	.secure-folder__status {
		color: var(--color-text-muted);
		text-align: center;
	}

	.secure-folder__list {
		margin: 0;
		padding: 0;
		list-style: none;
		background: var(--color-bg-surface);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		overflow: hidden;
	}

	.secure-folder__row + .secure-folder__row {
		border-top: 1px solid var(--color-border);
	}

	.secure-folder__link {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		gap: var(--space-1) var(--space-3);
		align-items: center;
		padding: var(--space-3) var(--space-4);
		color: var(--color-text);
		text-decoration: none;
	}

	a.secure-folder__link:hover {
		background: var(--color-bg-muted);
	}

	.secure-folder__link--off {
		color: var(--color-text-muted);
	}

	.secure-folder__name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.secure-folder__meta {
		grid-column: 2;
		color: var(--color-text-muted);
		font-size: var(--text-sm);
	}

	@media (width >= 640px) {
		.secure-folder__link {
			grid-template-columns: auto minmax(0, 1fr) 7rem 8rem;
		}

		.secure-folder__meta {
			grid-column: auto;
			text-align: right;
		}
	}
</style>
