<script lang="ts">
	/**
	 * Admin › Policies: the organization's comments switch.
	 *
	 * Comments and suggested edits are on unless an administrator turns them
	 * off here. Off hides every discussion, refuses new comments and
	 * suggestions, and stops "Can comment" being offered; nothing is
	 * deleted, and everything is back when it is turned on again. The hint
	 * says so, because "off" otherwise reads as "deleted".
	 *
	 * Saves on toggle, like the secure view switch beside it; a refusal is
	 * shown in the card and the box goes back to what the server holds.
	 * Design: `docs/architecture/comments-and-suggestions.md`.
	 */
	import { onMount } from 'svelte';
	import {
		fetchCommentSettings,
		setCommentsEnabled,
		type CommentSettingsDto
	} from '$lib/api/endpoints/comments';
	import { commentsFeature } from '$lib/stores/comments.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { formatDate } from '$lib/utils/display';
	import { t } from '$lib/i18n/index.svelte';

	let settings = $state<CommentSettingsDto | null>(null);
	let loadError = $state<string | null>(null);
	let saveError = $state<string | null>(null);
	let busy = $state(false);

	onMount(async () => {
		try {
			settings = await fetchCommentSettings();
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	async function toggle(input: HTMLInputElement) {
		if (!settings) return;
		busy = true;
		saveError = null;
		try {
			settings = await setCommentsEnabled(input.checked);
			// This admin's own viewer and share dialog should agree at once.
			commentsFeature.set(settings.enabled);
		} catch (e) {
			saveError = errorMessage(e);
			input.checked = settings.enabled;
		} finally {
			busy = false;
		}
	}
</script>

<div class="section-card" data-testid="admin-comments-card">
	<h2>{t('admin.comments.title', 'Comments and suggested edits')}</h2>
	<p class="muted">
		{t(
			'admin.comments.hint',
			'Lets people discuss a file in comment threads, mention each other, and suggest edits to text and Markdown files that an editor accepts or rejects. Turning it off hides every discussion and stops new comments and suggestions; nothing is deleted, and everything is back when it is turned on again.'
		)}
	</p>
	{#if loadError}
		<p class="section-result section-result--error" role="alert">{loadError}</p>
	{:else if !settings}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else}
		<label class="section-check">
			<input
				type="checkbox"
				data-testid="admin-comments-checkbox"
				checked={settings.enabled}
				disabled={busy}
				onchange={(e) => toggle(e.currentTarget)}
			/>
			<span>{t('admin.comments.enable', 'Allow comments and suggested edits')}</span>
		</label>
		{#if saveError}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="admin-comments-error"
			>
				{saveError}
			</p>
		{/if}
		{#if settings.updated_at}
			<p class="muted" data-testid="admin-comments-updated">
				{t(
					'admin.comments.updated',
					{ date: formatDate(settings.updated_at) },
					'Last changed {{date}}'
				)}
			</p>
		{/if}
	{/if}
</div>
