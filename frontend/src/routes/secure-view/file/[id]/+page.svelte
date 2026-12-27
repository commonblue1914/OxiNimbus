<script lang="ts">
	/**
	 * Secure viewer for one file: its pages, drawn by the server as PNGs with
	 * the viewer's name, email and the time across them.
	 *
	 * Nothing on this page can fetch the file itself — no download, no
	 * "open original", no client-side renderer handed the bytes. The server
	 * refuses those doors to a secure viewer anyway; the page simply never
	 * asks. Right-click, drag and print are discouraged here, which only
	 * slows down casual copying: a screenshot still works, and the watermark
	 * is what makes a leaked page traceable.
	 * Design: `docs/architecture/secure-view.md`.
	 */
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { SvelteMap } from 'svelte/reactivity';
	import Banner from '$lib/components/Banner.svelte';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import {
		describeSecureFile,
		securePageUrl,
		type SecureViewFileDto
	} from '$lib/api/endpoints/secureView';
	import { secureViewProblem } from '$lib/utils/secureView';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { t } from '$lib/i18n/index.svelte';

	const id = $derived(page.params.id ?? '');

	let file = $state<SecureViewFileDto | null>(null);
	let problem = $state<ReturnType<typeof secureViewProblem> | null>(null);
	let loading = $state(true);
	const loads = latestRequest();

	/** Pages whose picture failed (busy renderer, page too slow to draw). */
	const failed = new SvelteMap<number, true>();
	/** Pages whose picture has arrived: drops the size placeholder. */
	const loaded = new SvelteMap<number, true>();
	/**
	 * Per-page retry counter, appended to the address so the browser asks
	 * again: the server forbids caching, but an unchanged `src` is not
	 * re-requested by an `<img>`.
	 */
	const tries = new SvelteMap<number, number>();

	$effect(() => {
		const current = id;
		void load(current);
	});

	async function load(fileId: string) {
		const ctl = loads.next();
		loading = true;
		problem = null;
		file = null;
		failed.clear();
		loaded.clear();
		tries.clear();
		try {
			const dto = await describeSecureFile(fileId);
			if (!loads.isCurrent(ctl)) return;
			file = dto;
		} catch (e) {
			if (!loads.isCurrent(ctl)) return;
			problem = secureViewProblem(e);
		} finally {
			if (loads.isCurrent(ctl)) loading = false;
		}
	}

	const pages = $derived(
		file?.page_count ? Array.from({ length: file.page_count }, (_, i) => i + 1) : []
	);

	function pageSrc(n: number): string {
		const attempt = tries.get(n) ?? 0;
		const url = securePageUrl(id, n);
		return attempt > 0 ? `${url}?try=${attempt}` : url;
	}

	function retry(n: number) {
		failed.delete(n);
		tries.set(n, (tries.get(n) ?? 0) + 1);
	}

	function back() {
		if (history.length > 1) history.back();
		else void goto(resolve('/shared-with-me'));
	}

	/** Swallow the gestures that copy a picture out: the menu and a drag. */
	function block(e: Event) {
		e.preventDefault();
	}
</script>

<svelte:head
	><title>{file?.name ?? t('secure_view.title', 'Secure view')} · OxiNimbus</title></svelte:head
>

<ContentSection title={file?.name ?? t('secure_view.title', 'Secure view')}>
	{#snippet actions()}
		<Button icon="arrow-left" small data-testid="secure-view-back-btn" onclick={back}>
			{t('common.back', 'Back')}
		</Button>
	{/snippet}

	<div class="secure-view" data-testid="secure-view-file">
		{#if loading}
			<p class="secure-view__status">{t('common.loading', 'Loading…')}</p>
		{:else if problem}
			<EmptyState icon="eye-slash" title={problem.title} hint={problem.hint} error>
				{#if problem.retry}
					<Button small onclick={() => load(id)} data-testid="secure-view-reload">
						{t('common.retry', 'Retry')}
					</Button>
				{/if}
			</EmptyState>
		{:else if file}
			<Banner
				icon="shield-alt"
				title={t('secure_view.banner_title', 'View only')}
				body={t(
					'secure_view.banner_body',
					'Each page shows your name, email and the time. Downloading, syncing and editing are turned off.'
				)}
				testid="secure-view-banner"
			/>
			{#if !file.kind}
				<EmptyState
					icon="eye-slash"
					title={t('secure_view.cannot_show_title', "This file can't be shown here")}
					hint={t(
						'secure_view.cannot_show_hint',
						'Secure view shows PDFs, pictures and, where your organization has an editor for them, Office files. Ask the person who shared it for a PDF.'
					)}
				/>
			{:else if file.problem || pages.length === 0}
				<EmptyState
					icon="eye-slash"
					title={t('secure_view.cannot_draw_title', "This file can't be drawn")}
					hint={file.problem ?? ''}
				/>
			{:else}
				<p class="secure-view__print-note">
					{t('secure_view.print_note', 'Printing is turned off for view-only files.')}
				</p>
				<ol class="secure-view__pages" aria-label={file.name}>
					{#each pages as n (n)}
						<li
							class="secure-view__page"
							class:secure-view__page--waiting={!loaded.has(n) && !failed.has(n)}
							class:secure-view__page--paper={file.kind !== 'image'}
							data-testid={`secure-view-page-${n}`}
						>
							{#if failed.has(n)}
								<div class="secure-view__page-failed">
									<Icon name="exclamation-circle" />
									<span>{t('secure_view.page_failed', "This page couldn't be drawn.")}</span>
									<Button small onclick={() => retry(n)} data-testid={`secure-view-retry-${n}`}>
										{t('common.retry', 'Retry')}
									</Button>
								</div>
							{:else}
								<img
									src={pageSrc(n)}
									alt={t(
										'secure_view.page_alt',
										{ n, total: pages.length },
										'Page {{n}} of {{total}}'
									)}
									loading="lazy"
									decoding="async"
									draggable="false"
									oncontextmenu={block}
									ondragstart={block}
									onload={() => loaded.set(n, true)}
									onerror={() => failed.set(n, true)}
								/>
							{/if}
						</li>
					{/each}
				</ol>
			{/if}
		{/if}
	</div>
</ContentSection>

<style>
	.secure-view {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		max-width: 60rem;
		width: 100%;
		margin: 0 auto;
		padding: var(--space-4) 0;
	}

	.secure-view__status {
		color: var(--color-text-muted);
		text-align: center;
	}

	.secure-view__pages {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.secure-view__page {
		display: flex;
		justify-content: center;
		background: var(--color-bg-surface);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		overflow: hidden;
		user-select: none;
	}

	/* Until a picture arrives, hold its place so lazy loading fetches only
	   the pages near the screen instead of every zero-height one at once. */
	.secure-view__page--waiting {
		min-height: 16rem;
	}

	.secure-view__page--waiting.secure-view__page--paper {
		aspect-ratio: 1 / 1.414;
	}

	.secure-view__page img {
		display: block;
		max-width: 100%;
		height: auto;
		-webkit-user-drag: none;
		pointer-events: auto;
	}

	.secure-view__page-failed {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		align-items: center;
		justify-content: center;
		padding: var(--space-6);
		color: var(--color-text-muted);
	}

	.secure-view__print-note {
		display: none;
	}

	@media print {
		.secure-view__pages {
			display: none;
		}

		.secure-view__print-note {
			display: block;
		}
	}
</style>
