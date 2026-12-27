<script lang="ts">
	/**
	 * Admin › Policies: Office editing in this organization.
	 *
	 * The server's operator approves editors (Collabora Online, ONLYOFFICE
	 * Docs); here an administrator says whether their people use them, which
	 * ones, which one opens a document, and what "New document" makes.
	 *
	 * Each change is saved as it is made, like the cards beside it, and a
	 * refusal is shown in the card with every control back at what the server
	 * holds. All editors ticked is stored as "all", so one the operator adds
	 * later is included. A document open in an editor that is taken away can
	 * still be saved and closed there; the hint says so, because "off"
	 * otherwise reads as "unsaved work is lost".
	 * Design: `docs/architecture/office-editors.md`.
	 */
	import { onMount } from 'svelte';
	import {
		fetchOfficeSettings,
		saveOfficeSettings,
		type NewDocumentFormat,
		type OfficeSettingsDto,
		type SetOfficeSettingsDto
	} from '$lib/api/endpoints/wopi';
	import { officeEditors } from '$lib/stores/officeEditors.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { formatDate } from '$lib/utils/display';
	import { t } from '$lib/i18n/index.svelte';

	let settings = $state.raw<OfficeSettingsDto | null>(null);
	let loadError = $state<string | null>(null);
	let saveError = $state<string | null>(null);
	let busy = $state(false);
	/** Redraws the controls from `settings` after a refusal: the browser has
	 *  already moved them, and nothing in `settings` changed. */
	let redraw = $state(0);

	const allowed = $derived.by(() => {
		const editors = settings?.editors ?? [];
		const ids = settings?.allowed_editors;
		return ids ? editors.filter((e) => ids.includes(e.id)) : editors;
	});

	onMount(async () => {
		try {
			settings = await fetchOfficeSettings();
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	async function save(change: Partial<SetOfficeSettingsDto>) {
		if (!settings) return;
		busy = true;
		saveError = null;
		try {
			settings = await saveOfficeSettings({
				enabled: settings.enabled,
				allowed_editors: settings.allowed_editors ?? null,
				default_editor: settings.default_editor ?? null,
				new_documents: settings.new_documents,
				...change
			});
			// This admin's own menus should agree at once.
			void officeEditors.refresh();
		} catch (e) {
			saveError = errorMessage(e);
			redraw++;
		} finally {
			busy = false;
		}
	}

	function allow(id: string, on: boolean) {
		const all = settings?.editors ?? [];
		const ids = allowed.map((e) => e.id).filter((known) => known !== id);
		if (on) ids.push(id);
		const chosen = settings?.default_editor;
		void save({
			allowed_editors: ids.length === all.length ? null : ids,
			// One that is not among them is refused: this one, taken away, or
			// one the operator took out of the server.
			default_editor: chosen && ids.includes(chosen) ? chosen : null
		});
	}
</script>

<div class="section-card" data-testid="admin-office-card">
	<h2>{t('admin.office.title', 'Office editing')}</h2>
	<p class="muted">
		{t(
			'admin.office.hint',
			'Lets people edit documents, spreadsheets and presentations together in the browser. A document that is open when you turn this off, or take its editor away, can still be saved and closed.'
		)}
	</p>
	{#if loadError}
		<p class="section-result section-result--error" role="alert">{loadError}</p>
	{:else if !settings}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if !settings.available}
		<p class="muted" data-testid="admin-office-unavailable">
			{t(
				'admin.office.unavailable',
				'This server has no Office editor yet. Whoever runs the server connects Collabora Online or ONLYOFFICE Docs to it.'
			)}
		</p>
	{:else}
		{#key redraw}
			<div class="section-form">
				<label class="section-check">
					<input
						type="checkbox"
						data-testid="admin-office-checkbox"
						checked={settings.enabled}
						disabled={busy}
						onchange={(e) => void save({ enabled: e.currentTarget.checked })}
					/>
					<span>{t('admin.office.enable', 'Allow Office editing')}</span>
				</label>

				<fieldset class="office-editors">
					<legend>{t('admin.office.editors', 'Editors')}</legend>
					{#each settings.editors as editor (editor.id)}
						<div class="office-editors__row" data-testid="admin-office-editor-{editor.id}">
							<label class="section-check">
								<input
									type="checkbox"
									data-testid="admin-office-allow-{editor.id}-checkbox"
									checked={allowed.includes(editor)}
									disabled={busy || !settings.enabled}
									onchange={(e) => allow(editor.id, e.currentTarget.checked)}
								/>
								<span>{editor.name}</span>
							</label>
							{#if !editor.reachable}
								<span class="section-chip section-chip--warning">
									{t('admin.office.unreachable', 'Not answering')}
								</span>
							{:else}
								<span class="muted">
									{t(
										'admin.office.file_types',
										{ count: editor.extension_count },
										'{{count}} file types'
									)}
								</span>
								{#if editor.signs_requests === false}
									<span class="section-chip section-chip--warning">
										{t('admin.office.unsigned', 'Requests not signed')}
									</span>
									<span class="muted office-editors__hint">
										{t(
											'admin.office.unsigned_hint',
											'This editor does not sign its requests, so the server cannot tell them from a copied link. Whoever runs the server can turn signing on in the editor.'
										)}
									</span>
								{/if}
							{/if}
						</div>
					{/each}
				</fieldset>

				{#if allowed.length > 1}
					<label>
						<span>{t('admin.office.default_editor', 'Opens documents')}</span>
						<select
							data-testid="admin-office-default-select"
							disabled={busy || !settings.enabled}
							value={settings.default_editor ?? allowed[0].id}
							onchange={(e) => void save({ default_editor: e.currentTarget.value })}
						>
							{#each allowed as editor (editor.id)}
								<option value={editor.id}>{editor.name}</option>
							{/each}
						</select>
						<span class="muted">
							{t(
								'admin.office.default_hint',
								'People can pick another one from a file’s menu. Everyone who edits the same document at the same time uses the same editor.'
							)}
						</span>
					</label>
				{/if}

				<label>
					<span>{t('admin.office.new_documents', 'New documents')}</span>
					<select
						data-testid="admin-office-new-documents-select"
						disabled={busy || !settings.enabled}
						value={settings.new_documents}
						onchange={(e) =>
							void save({ new_documents: e.currentTarget.value as NewDocumentFormat })}
					>
						<option value="opendocument">
							{t('admin.office.opendocument', 'OpenDocument (.odt, .ods, .odp)')}
						</option>
						<option value="microsoft">
							{t('admin.office.microsoft', 'Microsoft Office (.docx, .xlsx, .pptx)')}
						</option>
					</select>
				</label>
			</div>
		{/key}
		{#if saveError}
			<p class="section-result section-result--error" role="alert" data-testid="admin-office-error">
				{saveError}
			</p>
		{/if}
		{#if settings.updated_at}
			<p class="muted" data-testid="admin-office-updated">
				{t(
					'admin.office.updated',
					{ date: formatDate(settings.updated_at) },
					'Last changed {{date}}'
				)}
			</p>
		{/if}
	{/if}
</div>

<style>
	.office-editors {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		border: none;
	}

	.office-editors legend {
		padding: 0;
		margin-bottom: var(--space-1);
		font-size: var(--text-sm);
		color: var(--color-text-secondary);
	}

	.office-editors__row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-1) var(--space-3);
	}

	.office-editors__hint {
		flex-basis: 100%;
	}
</style>
