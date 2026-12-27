<script lang="ts">
	/**
	 * Admin › Policies: the organization's secure view switch.
	 *
	 * Secure view lets people share a file or folder "view only": the
	 * recipient sees watermarked pages and can't download, sync or edit.
	 * Off by default. Turning it off stops new secure-viewer shares and
	 * stops drawing pages; existing shares are kept and work again when it
	 * is turned back on — the hint says so, because "off" otherwise reads as
	 * "revoked".
	 *
	 * Saves on toggle, like the registration switch: there is nothing to
	 * review first. A refusal is shown in the card, not as a toast, and the
	 * box goes back to what the server holds.
	 * Design: `docs/architecture/secure-view.md`.
	 */
	import { onMount } from 'svelte';
	import {
		fetchSecureViewSettings,
		setSecureViewEnabled,
		type SecureViewSettingsDto
	} from '$lib/api/endpoints/secureView';
	import { secureView } from '$lib/stores/secureView.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { formatDate } from '$lib/utils/display';
	import { t } from '$lib/i18n/index.svelte';

	let settings = $state<SecureViewSettingsDto | null>(null);
	let loadError = $state<string | null>(null);
	let saveError = $state<string | null>(null);
	let busy = $state(false);

	onMount(async () => {
		try {
			settings = await fetchSecureViewSettings();
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	async function toggle(input: HTMLInputElement) {
		if (!settings) return;
		const want = input.checked;
		busy = true;
		saveError = null;
		try {
			settings = await setSecureViewEnabled(want);
			// This admin's own share dialog should agree at once.
			secureView.set(settings.enabled);
		} catch (e) {
			saveError = errorMessage(e);
			input.checked = settings.enabled;
		} finally {
			busy = false;
		}
	}
</script>

<div class="section-card" data-testid="admin-secure-view-card">
	<h2>{t('admin.secure_view.title', 'View-only sharing (secure view)')}</h2>
	<p class="muted">
		{t(
			'admin.secure_view.hint',
			'Lets people share a PDF, a picture or an Office file so the recipient only sees watermarked pages with their own name, email and the time: no download, no sync, no editing. Turning it off stops new view-only shares and hides the pages; existing shares are kept and work again when it is turned back on. Office files need Collabora Online among the editors under Office editing.'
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
				data-testid="admin-secure-view-checkbox"
				checked={settings.enabled}
				disabled={busy}
				onchange={(e) => toggle(e.currentTarget)}
			/>
			<span>{t('admin.secure_view.enable', 'Allow view-only sharing')}</span>
		</label>
		{#if saveError}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="admin-secure-view-error"
			>
				{saveError}
			</p>
		{/if}
		{#if settings.updated_at}
			<p class="muted" data-testid="admin-secure-view-updated">
				{t(
					'admin.secure_view.updated',
					{ date: formatDate(settings.updated_at) },
					'Last changed {{date}}'
				)}
			</p>
		{/if}
	{/if}
</div>
