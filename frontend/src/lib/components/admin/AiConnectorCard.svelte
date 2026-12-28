<script lang="ts">
	/**
	 * Admin › Policies: whether people may let AI apps read their files, and
	 * on which terms.
	 *
	 * Each change is saved as it is made, like the cards beside it, and always
	 * as the whole setting, because the server replaces it. A refusal is shown
	 * in the card with every control back at what the server holds.
	 *
	 * Two things read as the opposite of what they do, so the card says them:
	 * an empty list of apps allows ANY app, and a connection key works in any
	 * app whatever the list says.
	 */
	import { onMount, tick } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import {
		THIS_COMPUTER,
		fetchAiConnectorSettings,
		saveAiConnectorSettings,
		type AiConnectorSettingsDto,
		type SetAiConnectorSettingsDto
	} from '$lib/api/endpoints/aiConnector';
	import Button from '$lib/components/Button.svelte';
	import CopyField from '$lib/components/CopyField.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog } from '$lib/stores/dialogs.svelte';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';

	/** The server's limit. */
	const MAX_APPS = 50;
	const SUGGESTED = ['claude.ai', 'chatgpt.com', THIS_COMPUTER];

	const uid = $props.id();

	let settings = $state.raw<AiConnectorSettingsDto | null>(null);
	let loadError = $state<string | null>(null);
	/** Shown at the control it is about: the card is taller than a phone. */
	let saveError = $state<{ text: string; at: string } | null>(null);
	let busy = $state(false);
	/** Redraws the controls from `settings` after a refusal: the browser has
	 *  already moved them, and nothing in `settings` changed. */
	let redraw = $state(0);

	const allowed = $derived(settings?.allowed_apps ?? []);
	/** Nothing below the switch does anything while it is off. */
	const locked = $derived(busy || !settings?.available || !settings.enabled);

	onMount(async () => {
		try {
			settings = await fetchAiConnectorSettings();
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	/** `adding`: the app this change adds, which a 400 is then about. */
	async function save(
		change: Partial<SetAiConnectorSettingsDto>,
		adding?: string
	): Promise<boolean> {
		if (!settings) return false;
		// One at a time, also if a click comes before the controls are drawn
		// disabled: a second document would undo what the first one changes.
		if (busy) {
			redraw++;
			return false;
		}
		const pressed = document.activeElement;
		busy = true;
		saveError = null;
		try {
			settings = await saveAiConnectorSettings({
				enabled: settings.enabled,
				personal_keys: settings.personal_keys,
				protected_files: settings.protected_files,
				network: settings.network,
				allowed_apps: settings.allowed_apps,
				...change
			});
			return true;
		} catch (e) {
			const badApp = adding !== undefined && e instanceof ApiError && e.status === 400;
			saveError = {
				at: Object.keys(change)[0],
				text: badApp
					? t(
							'admin.ai_connector.bad_app',
							{ name: adding },
							'“{{name}}” is not a host name such as claude.ai.'
						)
					: errorMessage(e)
			};
			redraw++;
			return false;
		} finally {
			busy = false;
			await tick();
			// Being disabled meanwhile took the keyboard from it.
			if (document.activeElement === document.body && pressed instanceof HTMLElement) {
				pressed.focus();
			}
		}
	}

	// ── Allowed apps ────────────────────────────────────────────────────

	let typed = $state('');
	const appRefused = $derived(saveError?.at === 'allowed_apps' && typed !== '');
	let typedInput = $state<HTMLInputElement | null>(null);
	/** Says what the list means. Takes the keyboard from a button that went. */
	let listState = $state<HTMLElement | null>(null);

	function appLabel(app: string): string {
		return app === THIS_COMPUTER
			? t('admin.ai_connector.own_computers', "Apps on people's own computers")
			: app;
	}

	async function addTyped(e: SubmitEvent) {
		e.preventDefault();
		const app = typed.trim();
		if (!app) return;
		if (await save({ allowed_apps: [...allowed, app] }, app)) typed = '';
		await tick();
		typedInput?.focus();
	}

	async function addSuggested(app: string) {
		await save({ allowed_apps: [...allowed, app] }, app);
		await tick();
		listState?.focus();
	}

	async function removeApp(app: string) {
		const rest = allowed.filter((a) => a !== app);
		if (
			rest.length === 0 &&
			!(await confirmDialog({
				title: t('admin.ai_connector.last_app_title', 'Allow any AI app?'),
				message: t(
					'admin.ai_connector.last_app_body',
					'This is the last app in the list. Without it the list is empty, and people can connect any AI app.'
				),
				confirmText: t('admin.ai_connector.last_app_confirm', 'Allow any app'),
				danger: true
			}))
		) {
			return;
		}
		await save({ allowed_apps: rest });
		await tick();
		listState?.focus();
	}
</script>

{#snippet refusal(at: keyof SetAiConnectorSettingsDto)}
	{#if saveError?.at === at}
		<p
			id="{uid}-error"
			class="section-result section-result--error"
			role="alert"
			data-testid="admin-ai-error"
		>
			{saveError.text}
		</p>
	{/if}
{/snippet}

{#snippet option(
	name: 'protected_files' | 'network',
	checked: boolean,
	change: Partial<SetAiConnectorSettingsDto>,
	testid: string,
	text: string,
	hint: string
)}
	<div class="ai-card__option">
		<label class="section-check">
			<input
				type="radio"
				name="{uid}-{name}"
				{checked}
				disabled={locked}
				aria-describedby="{uid}-{testid}"
				data-testid="admin-ai-{testid}"
				onchange={() => void save(change)}
			/>
			<span>{text}</span>
		</label>
		<p class="muted ai-card__hint" id="{uid}-{testid}">{hint}</p>
	</div>
{/snippet}

<div class="section-card" data-testid="admin-ai-card">
	<h2>{t('admin.ai_connector.title', 'AI apps')}</h2>
	<div class="ai-card__intro">
		<p class="muted">
			{t(
				'admin.ai_connector.hint',
				'Lets people connect AI apps such as Claude, ChatGPT or an AI on their own computer. The app can search and read the files that person can open. It cannot change, delete or share anything, and it cannot read files shared for viewing only.'
			)}
		</p>
		<p class="muted">
			{t(
				'admin.ai_connector.leaves',
				'What an app reads is sent to whoever runs the AI behind it, and their terms apply. Depending on the plan, some of them may use it for training. AI apps stay off until you turn them on.'
			)}
		</p>
	</div>
	{#if loadError}
		<p class="section-result section-result--error" role="alert">{loadError}</p>
	{:else if !settings}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else}
		{#if !settings.available}
			<p class="section-result section-result--warn" data-testid="admin-ai-unavailable">
				{t(
					'admin.ai_connector.unavailable',
					{ setting: 'OXICLOUD_ENABLE_AI_CONNECTOR' },
					'Whoever runs this server has switched AI apps off for everyone, with the setting {{setting}}. What is chosen here is kept, but does nothing until they switch it on.'
				)}
			</p>
		{/if}
		{#key redraw}
			<div class="section-form ai-card__form">
				<div class="ai-card__group">
					<label class="section-check">
						<input
							type="checkbox"
							data-testid="admin-ai-checkbox"
							checked={settings.enabled}
							disabled={busy || !settings.available}
							onchange={(e) => void save({ enabled: e.currentTarget.checked })}
						/>
						<span>{t('admin.ai_connector.enable', 'Let people connect AI apps')}</span>
					</label>
					{@render refusal('enabled')}
					{#if settings.available && !settings.enabled}
						<p class="muted" data-testid="admin-ai-off-hint">
							{t(
								'admin.ai_connector.off_hint',
								'You can change the settings below once this is turned on.'
							)}
						</p>
					{/if}
				</div>

				<div class="ai-card__group">
					<CopyField
						label={t('admin.ai_connector.address', 'Address people give to their AI app')}
						value={settings.url}
						data-testid="admin-ai-url"
					/>
					{#if !settings.sign_in}
						<p class="section-result section-result--warn" data-testid="admin-ai-no-sign-in">
							{t(
								'admin.ai_connector.no_sign_in',
								{ setting: 'OXICLOUD_BASE_URL' },
								'Apps cannot sign people in yet, because that needs this server to have a public https address (setting {{setting}}). Until then only connection keys work.'
							)}
						</p>
					{/if}
				</div>

				<div class="ai-card__group">
					<label class="section-check">
						<input
							type="checkbox"
							data-testid="admin-ai-keys-checkbox"
							checked={settings.personal_keys}
							disabled={locked}
							aria-describedby="{uid}-keys"
							onchange={(e) => void save({ personal_keys: e.currentTarget.checked })}
						/>
						<span>{t('admin.ai_connector.keys', 'Allow connection keys')}</span>
					</label>
					<p class="muted ai-card__hint" id="{uid}-keys">
						{t(
							'admin.ai_connector.keys_hint',
							'For apps that cannot sign in. A key works in any app, so the list of allowed apps does not apply to it: turn keys off to hold people to the list. That also stops the keys people already have. They work again if you turn keys back on.'
						)}
					</p>
					{@render refusal('personal_keys')}
				</div>

				<fieldset class="ai-card__group" data-testid="admin-ai-apps">
					<legend>{t('admin.ai_connector.apps', 'Allowed apps')}</legend>
					<p class="muted" tabindex="-1" bind:this={listState} data-testid="admin-ai-apps-state">
						{allowed.length === 0
							? t(
									'admin.ai_connector.any_app',
									'The list is empty, so people can connect any AI app. Add an app to allow only the ones listed.'
								)
							: t('admin.ai_connector.only_these', 'Only these apps can be connected:')}
					</p>
					{#if allowed.length > 0}
						<ul class="ai-card__apps">
							{#each allowed as app (app)}
								<li class="ai-card__app" data-testid="admin-ai-app-{app}">
									<span class="ai-card__app-name">{appLabel(app)}</span>
									<Button
										small
										disabled={locked}
										title={t(
											'admin.ai_connector.remove_named',
											{ name: appLabel(app) },
											'Remove {{name}}'
										)}
										data-testid="admin-ai-app-remove-{app}"
										onclick={() => void removeApp(app)}
									>
										{t('common.remove', 'Remove')}
									</Button>
								</li>
							{/each}
						</ul>
						{#if settings.personal_keys}
							<p class="section-result section-result--warn" data-testid="admin-ai-keys-unbound">
								{t(
									'admin.ai_connector.keys_unbound',
									'Connection keys are allowed, and a key works in any app. Turn keys off if people may only use the apps in this list.'
								)}
							</p>
						{/if}
					{/if}

					{#if allowed.length >= MAX_APPS}
						<p class="muted">
							{t(
								'admin.ai_connector.apps_full',
								{ max: MAX_APPS },
								'The list is full: it holds {{max}} apps. Remove one to add another.'
							)}
						</p>
						{@render refusal('allowed_apps')}
					{:else}
						<form class="ai-card__add" data-testid="admin-ai-app-form" onsubmit={addTyped}>
							<label class="ai-card__add-label" for="{uid}-app">
								{t(
									'admin.ai_connector.add_label',
									'Add an app by its host name, such as claude.ai'
								)}
							</label>
							<div class="ai-card__add-row">
								<input
									id="{uid}-app"
									class="ai-card__add-input"
									type="text"
									bind:this={typedInput}
									bind:value={typed}
									disabled={locked}
									autocapitalize="off"
									autocomplete="off"
									spellcheck="false"
									aria-invalid={appRefused ? 'true' : undefined}
									aria-describedby={appRefused ? `${uid}-error` : undefined}
									data-testid="admin-ai-app-input"
									oninput={() => (saveError = null)}
								/>
								<Button
									small
									type="submit"
									disabled={locked || !typed.trim()}
									data-testid="admin-ai-app-add"
								>
									{t('common.add', 'Add')}
								</Button>
							</div>
							{@render refusal('allowed_apps')}
						</form>
						<div class="ai-card__suggested">
							{#each SUGGESTED.filter((app) => !allowed.includes(app)) as app (app)}
								<Button
									small
									icon="plus"
									disabled={locked}
									title={t(
										'admin.ai_connector.add_named',
										{ name: appLabel(app) },
										'Allow {{name}}'
									)}
									data-testid="admin-ai-suggest-{app}"
									onclick={() => void addSuggested(app)}
								>
									{appLabel(app)}
								</Button>
							{/each}
						</div>
					{/if}
				</fieldset>

				<fieldset class="ai-card__group">
					<legend
						>{t(
							'admin.ai_connector.protected',
							'Files that have to stay inside the organization'
						)}</legend
					>
					{@render option(
						'protected_files',
						settings.protected_files === 'block',
						{ protected_files: 'block' },
						'protected-block',
						t('admin.ai_connector.protected_block', 'AI apps cannot read them (recommended)'),
						t(
							'admin.ai_connector.protected_block_hint',
							'Files your data protection rules keep inside the organization stay inside. So do drives that do not allow sharing, or sharing with people outside.'
						)
					)}
					{@render option(
						'protected_files',
						settings.protected_files === 'allow',
						{ protected_files: 'allow' },
						'protected-allow',
						t('admin.ai_connector.protected_allow', 'AI apps can read them'),
						t(
							'admin.ai_connector.protected_allow_hint',
							'For organizations that run their own AI. Data protection rules and the sharing rules of drives then keep nothing from AI apps.'
						)
					)}
					{@render refusal('protected_files')}
				</fieldset>

				<fieldset class="ai-card__group">
					<legend>{t('admin.ai_connector.network', 'Network rules')}</legend>
					{@render option(
						'network',
						settings.network === 'follow',
						{ network: 'follow' },
						'network-follow',
						t('admin.ai_connector.network_follow', 'AI apps follow your network rules'),
						t(
							'admin.ai_connector.network_follow_hint',
							"An app on someone's own computer then works where that person does. Claude and ChatGPT call from their own data centres, so network rules keep them out."
						)
					)}
					{@render option(
						'network',
						settings.network === 'anywhere',
						{ network: 'anywhere' },
						'network-anywhere',
						t('admin.ai_connector.network_anywhere', 'AI apps can call from anywhere'),
						t(
							'admin.ai_connector.network_anywhere_hint',
							'Needed for Claude and ChatGPT if you have network rules. Apps and keys that people have connected then also work outside your networks.'
						)
					)}
					{@render refusal('network')}
				</fieldset>
			</div>
		{/key}
		{#if settings.updated_at}
			<p class="muted ai-card__updated" data-testid="admin-ai-updated">
				{t(
					'admin.ai_connector.updated',
					{ date: formatDate(settings.updated_at) },
					'Last changed {{date}}'
				)}
			</p>
		{/if}
	{/if}
</div>

<style>
	.ai-card__intro {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.ai-card__form {
		margin-top: var(--space-4);
		gap: var(--space-4);
	}

	.ai-card__group {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-width: 0;
		border: none;
	}

	.ai-card__group legend {
		margin-bottom: var(--space-1);
		color: var(--color-text-heading);
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
	}

	/* Under the words of its control, not under the box. */
	.ai-card__hint {
		padding-inline-start: var(--space-6);
	}

	.ai-card__option input {
		accent-color: var(--color-accent);
	}

	.ai-card__apps {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		color: var(--color-text);
		list-style: none;
	}

	.ai-card__app {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-1) 0;
		border-bottom: 1px solid var(--color-border-faint);
	}

	.ai-card__app-name {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.ai-card__add {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.ai-card__add-label {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
	}

	.ai-card__add-row,
	.ai-card__suggested {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.ai-card__add-input {
		flex: 1 1 12rem;
		min-width: 0;
	}

	.ai-card__updated {
		margin-top: var(--space-3);
	}
</style>
