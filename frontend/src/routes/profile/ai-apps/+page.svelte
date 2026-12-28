<script lang="ts">
	/**
	 * My Profile → AI apps: how to connect an AI app that may read one's
	 * files, connection keys for apps that cannot sign in, and what is
	 * connected.
	 *
	 * The list shows whatever the organization chose. What stopped working
	 * because of that choice works again when it is taken back, so its owner
	 * has to be able to remove it meanwhile.
	 */
	import { onMount, tick } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import {
		THIS_COMPUTER,
		createAiKey,
		disconnectAiApp,
		fetchAiConnections,
		fetchAiConnector,
		type AiConnectionDto,
		type AiConnectorDto,
		type CreatedAiKeyDto
	} from '$lib/api/endpoints/aiConnector';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import CopyField from '$lib/components/CopyField.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog } from '$lib/stores/dialogs.svelte';
	import { serverConfig } from '$lib/stores/serverConfig.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { copyText } from '$lib/utils/clipboard';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';
	import { lastSeenAgo } from '$lib/utils/time';

	/** The most the server keeps per person. Here only to word a refusal. */
	const MAX_CONNECTIONS = 50;

	let connector = $state.raw<AiConnectorDto | null>(null);
	let connections = $state.raw<AiConnectionDto[]>([]);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let loads = 0;

	async function load() {
		// Only the newest answer counts: one asked for before a disconnect
		// would bring the row back.
		const mine = ++loads;
		loading = true;
		loadError = null;
		try {
			const answers = await Promise.all([fetchAiConnector(), fetchAiConnections()]);
			if (mine === loads) [connector, connections] = answers;
		} catch (e) {
			if (mine === loads) loadError = errorMessage(e);
		} finally {
			if (mine === loads) loading = false;
		}
	}

	onMount(async () => {
		if (!session.loaded) await session.load();
		// The server refuses guests; the page says so instead of asking.
		if (!session.isExternalUser) await load();
	});

	// ── Connection keys ─────────────────────────────────────────────────

	let keyName = $state('');
	let keyLasts = $state('90');
	const making = useAsyncAction(keyErrorMessage);
	/** The new key, for as long as its dialog is open and no longer. */
	let created = $state.raw<CreatedAiKeyDto | null>(null);

	const sample = $derived(
		created && connector
			? JSON.stringify(
					{
						mcpServers: {
							oxinimbus: {
								type: 'http',
								url: connector.url,
								headers: { Authorization: `Bearer ${created.key}` }
							}
						}
					},
					null,
					2
				)
			: ''
	);

	/** The server's own words are English and meant for whoever writes an app. */
	function keyErrorMessage(e: unknown): string {
		if (e instanceof ApiError && e.status === 403) {
			return t('profile.ai_apps.keys_off', 'Your organization does not allow connection keys.');
		}
		if (e instanceof ApiError && e.status === 400) {
			return connections.length >= MAX_CONNECTIONS
				? t(
						'profile.ai_apps.too_many',
						{ max: MAX_CONNECTIONS },
						'You have {{max}} apps and keys, which is the most there can be. Disconnect one first.'
					)
				: t('profile.ai_apps.key_name_bad', 'Give the key another name.');
		}
		return errorMessage(e);
	}

	async function makeKey(e: SubmitEvent) {
		e.preventDefault();
		const name = keyName.trim();
		if (!name) return;
		const made = await making.run(async () => {
			try {
				created = await createAiKey({
					name,
					expires_in_days: keyLasts === 'never' ? null : Number(keyLasts)
				});
			} catch (err) {
				// The refusal comes from something that changed since: show it.
				await load();
				throw err;
			}
		});
		if (!made) return;
		keyName = '';
		await load();
	}

	// ── What is connected ───────────────────────────────────────────────

	let listHeading = $state<HTMLElement | null>(null);

	/** For when the button that was pressed is gone or was switched off: do
	 *  not leave the keyboard on nothing. */
	async function focusList() {
		await tick();
		listHeading?.focus();
	}

	/** The key goes with the dialog. */
	function closeCreated() {
		created = null;
		void focusList();
	}

	function whereTo(c: AiConnectionDto): string {
		if (c.kind === 'key') return t('profile.ai_apps.kind_key', 'Connection key');
		if (c.app_host === THIS_COMPUTER)
			return t('profile.ai_apps.this_computer', 'On your own computer');
		return c.app_host ?? '';
	}

	/** Connected, but not something the organization allows any more. */
	function isBlocked(c: AiConnectionDto): boolean {
		if (!connector?.enabled) return false; // The top of the page says it for all of them.
		if (c.kind === 'key') return !connector.personal_keys;
		const allowed = connector.allowed_apps;
		return allowed.length > 0 && !allowed.includes(c.app_host ?? '');
	}

	async function disconnect(c: AiConnectionDto) {
		const done = await confirmDialog({
			title: t('profile.ai_apps.disconnect_title', { name: c.name }, 'Disconnect {{name}}?'),
			message:
				c.kind === 'key'
					? t(
							'profile.ai_apps.disconnect_key_body',
							'Apps that use this key can no longer read your files. The key cannot be used again.'
						)
					: t(
							'profile.ai_apps.disconnect_body',
							'The app can no longer read your files. You can connect it again later.'
						),
			confirmText: t('profile.ai_apps.disconnect', 'Disconnect'),
			danger: true,
			action: async () => {
				try {
					await disconnectAiApp(c.id);
				} catch (e) {
					// Gone already, from another tab: that is what was asked for.
					if (!(e instanceof ApiError && e.status === 404)) throw e;
				}
			}
		});
		if (!done) return;
		ui.notify(
			t('profile.ai_apps.disconnected', { name: c.name }, '{{name}} is disconnected.'),
			'success'
		);
		await load();
		await focusList();
	}
</script>

<svelte:head>
	<title>{t('profile.section_ai_apps', 'AI apps')} · OxiNimbus</title>
</svelte:head>

{#snippet appCell(c: AiConnectionDto)}
	<span class="ai-apps__name">{c.name}</span>
	<small class="section-cell__sub ai-apps__fact">{whereTo(c)}</small>
	{#if isBlocked(c)}
		<small class="section-cell__sub ai-apps__fact">
			{t('profile.ai_apps.blocked', 'Your organization does not allow this at the moment')}
		</small>
	{/if}
{/snippet}

{#snippet connectedCell(c: AiConnectionDto)}
	{formatDate(c.created_at)}
{/snippet}

{#snippet lastUsedCell(c: AiConnectionDto)}
	{lastSeenAgo(c.last_used_at)}
{/snippet}

{#snippet endsCell(c: AiConnectionDto)}
	{c.expires_at
		? formatDate(c.expires_at)
		: t('profile.ai_apps.ends_unused', 'After 90 days without use')}
{/snippet}

{#snippet actionsCell(c: AiConnectionDto)}
	<Button
		small
		title={t('profile.ai_apps.disconnect_named', { name: c.name }, 'Disconnect {{name}}')}
		data-testid="profile-ai-disconnect-{c.id}"
		onclick={() => void disconnect(c)}
	>
		{t('profile.ai_apps.disconnect', 'Disconnect')}
	</Button>
{/snippet}

<ContentSection title={t('profile.section_ai_apps', 'AI apps')}>
	{#if session.isExternalUser}
		<p class="muted" data-testid="profile-ai-guest">
			{t('profile.ai_apps.guest', 'AI apps can only be connected by members of the organization.')}
		</p>
	{:else}
		{#if loadError}
			<div class="section-card">
				<p
					class="section-result section-result--error"
					role="alert"
					data-testid="profile-ai-load-error"
				>
					{loadError}
				</p>
				<div class="section-card__actions">
					<Button small disabled={loading} data-testid="profile-ai-retry" onclick={load}>
						{t('common.retry', 'Try Again')}
					</Button>
				</div>
			</div>
		{/if}

		{#if connector}
			{#if !connector.enabled}
				<div class="section-card ai-apps__card" data-testid="profile-ai-off">
					<h2>{t('profile.ai_apps.off_title', 'AI apps are switched off')}</h2>
					<p>
						{serverConfig.features.ai_connector
							? t(
									'profile.ai_apps.off_body',
									'Your organization has AI apps switched off. An administrator can turn them on.'
								)
							: t(
									'profile.ai_apps.off_server_body',
									'AI apps are switched off on this server. Whoever runs the server can turn them on.'
								)}
					</p>
					{#if connections.length > 0}
						<p>
							{t(
								'profile.ai_apps.off_connections',
								'What you connected before cannot read your files now. It can again once AI apps are turned on, unless you disconnect it.'
							)}
						</p>
					{/if}
				</div>
			{:else}
				<div class="section-card ai-apps__card" data-testid="profile-ai-connect">
					<h2>{t('profile.ai_apps.connect_title', 'Connect an AI app')}</h2>
					<p>
						{t(
							'profile.ai_apps.connect_body',
							'Let an AI app such as Claude or ChatGPT, or one that runs on your own computer, search and read the files you can open. It cannot change, delete or share anything, and it cannot read files that were shared with you for viewing only.'
						)}
					</p>
					<p data-testid="profile-ai-leaves">
						{t(
							'profile.ai_apps.leaves',
							'What an AI app reads is sent to whoever runs the AI behind it, and their terms apply.'
						)}
					</p>
					<CopyField
						label={t('profile.ai_apps.address', 'Address for your AI app')}
						value={connector.url}
						data-testid="profile-ai-url"
					/>
					{#if connector.sign_in}
						<ol class="ai-apps__steps" data-testid="profile-ai-steps">
							<li>
								{t(
									'profile.ai_apps.step_open',
									'Open the settings of your AI app and look for connectors. Some apps call them MCP servers.'
								)}
							</li>
							<li>
								{t(
									'profile.ai_apps.step_add',
									'Add a custom connector and give it the address above.'
								)}
							</li>
							<li>
								{t(
									'profile.ai_apps.step_allow',
									'When the app asks, sign in to OxiNimbus and press Allow.'
								)}
							</li>
						</ol>
						{#if connector.allowed_apps.length > 0}
							<div data-testid="profile-ai-allowed">
								<p>
									{t(
										'profile.ai_apps.allowed',
										'Your organization allows these apps to be connected this way:'
									)}
								</p>
								<ul class="ai-apps__allowed">
									{#each connector.allowed_apps as app (app)}
										<li>
											{app === THIS_COMPUTER
												? t('profile.ai_apps.allowed_own_computer', 'Apps on your own computer')
												: app}
										</li>
									{/each}
								</ul>
							</div>
						{/if}
					{:else}
						<p class="section-result section-result--warn" data-testid="profile-ai-no-sign-in">
							{connector.personal_keys
								? t(
										'profile.ai_apps.no_sign_in',
										'Apps cannot sign in here, because that needs this server to have a public https address. Only connection keys work: create one below.'
									)
								: t(
										'profile.ai_apps.no_way_in',
										'Apps cannot sign in here, because that needs this server to have a public https address. Your organization does not allow connection keys either, so no app can be connected at the moment.'
									)}
						</p>
					{/if}
				</div>

				<div class="section-card ai-apps__card" data-testid="profile-ai-keys">
					<h2>{t('profile.ai_apps.keys_title', 'Connection keys')}</h2>
					{#if connector.personal_keys}
						<p>
							{t(
								'profile.ai_apps.keys_body',
								'For AI apps that cannot sign in, which is common for apps that run on your own computer. A key lets an app read the same files, so keep it as safe as a password.'
							)}
						</p>
						<form class="section-form" data-testid="profile-ai-key-form" onsubmit={makeKey}>
							<label>
								<span>{t('profile.ai_apps.key_name', 'Name')}</span>
								<input
									type="text"
									bind:value={keyName}
									required
									maxlength="100"
									autocomplete="off"
									placeholder={t(
										'profile.ai_apps.key_name_placeholder',
										'For example: AI on my laptop'
									)}
									disabled={making.busy}
									data-testid="profile-ai-key-name"
									oninput={making.clearError}
								/>
							</label>
							<label>
								<span>{t('profile.ai_apps.key_lasts', 'How long it lasts')}</span>
								<select
									bind:value={keyLasts}
									disabled={making.busy}
									data-testid="profile-ai-key-lasts"
								>
									<option value="30">{t('profile.ai_apps.lasts_30', '30 days')}</option>
									<option value="90">{t('profile.ai_apps.lasts_90', '90 days')}</option>
									<option value="365">{t('profile.ai_apps.lasts_365', '1 year')}</option>
									<option value="never">{t('profile.ai_apps.lasts_never', 'No end date')}</option>
								</select>
								<span class="muted">
									{t(
										'profile.ai_apps.lasts_hint',
										'A key also ends when it has not been used for 90 days, even one with no end date.'
									)}
								</span>
							</label>
							{#if making.error}
								<p
									class="section-result section-result--error"
									role="alert"
									data-testid="profile-ai-key-error"
								>
									{making.error}
								</p>
							{/if}
							<div class="section-card__actions">
								<Button
									variant="primary"
									type="submit"
									disabled={making.busy || !keyName.trim()}
									data-testid="profile-ai-key-submit"
								>
									{t('profile.ai_apps.key_create', 'Create a key')}
								</Button>
							</div>
						</form>
					{:else}
						<p data-testid="profile-ai-keys-off">
							{t('profile.ai_apps.keys_off', 'Your organization does not allow connection keys.')}
						</p>
					{/if}
				</div>
			{/if}

			<h2 class="section-section-title" tabindex="-1" bind:this={listHeading}>
				{t('profile.ai_apps.list_title', 'Connected apps and keys')}
			</h2>
			{#if connections.length === 0}
				<EmptyState
					icon="puzzle-piece"
					title={t('profile.ai_apps.empty_title', 'Nothing is connected')}
					hint={t('profile.ai_apps.empty_hint', 'No AI app can read your files.')}
				/>
			{:else}
				<DataTable
					variant="ai-connections"
					testId="profile-ai-connections"
					rows={connections}
					rowKey={(c) => c.id}
					rowTestId={(c) => `profile-ai-connection-${c.id}`}
					columns={[
						{
							area: 'app',
							label: t('profile.ai_apps.col_app', 'App'),
							cell: appCell,
							unlabelled: true
						},
						{
							area: 'connected',
							label: t('profile.ai_apps.col_connected', 'Connected'),
							cell: connectedCell
						},
						{
							area: 'lastused',
							label: t('profile.ai_apps.col_last_used', 'Last used'),
							cell: lastUsedCell
						},
						{ area: 'ends', label: t('profile.ai_apps.col_ends', 'Ends'), cell: endsCell },
						{ area: 'actions', label: '', cell: actionsCell, unlabelled: true }
					]}
				/>
			{/if}
		{:else if !loadError}
			<p class="muted">{t('common.loading', 'Loading…')}</p>
		{/if}
	{/if}
</ContentSection>

<Modal
	open={created !== null}
	size="lg"
	title={t('profile.ai_apps.created_title', 'Copy this key now')}
	onclose={closeCreated}
>
	{#if created && connector}
		<div class="ai-apps__created" data-testid="profile-ai-created">
			<p>
				{t(
					'profile.ai_apps.created_once',
					{ name: created.connection.name },
					'This is the key “{{name}}”. Copy it now: you will not see it again.'
				)}
			</p>
			<CopyField
				label={t('profile.ai_apps.created_key', 'Key')}
				value={created.key}
				data-testid="profile-ai-created-key"
			/>
			<h3 class="ai-apps__subtitle">{t('profile.ai_apps.created_use', 'How to use it')}</h3>
			<p>
				{t(
					'profile.ai_apps.created_use_body',
					'In the settings of your AI app, add an MCP server with this address. If the app has a field for a key, paste the key there. If it asks for a header, use this one.'
				)}
			</p>
			<CopyField
				label={t('profile.ai_apps.address', 'Address for your AI app')}
				value={connector.url}
				data-testid="profile-ai-created-url"
			/>
			<CopyField
				label={t('profile.ai_apps.created_header', 'Header')}
				value={`Authorization: Bearer ${created.key}`}
				data-testid="profile-ai-created-header"
			/>
			<details data-testid="profile-ai-created-sample">
				<summary>
					{t('profile.ai_apps.created_sample', 'For apps that are set up with a file')}
				</summary>
				<div class="ai-apps__sample">
					<p>
						{t(
							'profile.ai_apps.created_sample_body',
							'Many apps accept this text in their settings file.'
						)}
					</p>
					<!-- Focusable, so that the keyboard can scroll it sideways. -->
					<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
					<pre tabindex="0" data-testid="profile-ai-created-sample-text">{sample}</pre>
					<Button
						small
						icon="copy"
						data-testid="profile-ai-created-sample-copy"
						onclick={() => void copyText(sample)}
					>
						{t('common.copy', 'Copy')}
					</Button>
				</div>
			</details>
		</div>
	{/if}

	{#snippet footer()}
		<Button variant="primary" data-testid="profile-ai-created-done" onclick={closeCreated}>
			{t('profile.app_pw_saved_it', "I've saved it")}
		</Button>
	{/snippet}
</Modal>

<style>
	.ai-apps__card,
	.ai-apps__created {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-width: 0;
		color: var(--color-text);
	}

	/* The gap spaces them; the heading's own margin would double it. */
	.ai-apps__card > h2 {
		margin: 0;
	}

	.ai-apps__card > p,
	.ai-apps__steps {
		max-width: 48rem;
	}

	.ai-apps__steps,
	.ai-apps__allowed {
		padding-inline-start: var(--space-5);
	}

	.ai-apps__steps li + li,
	.ai-apps__allowed li + li {
		margin-top: var(--space-1);
	}

	.ai-apps__allowed {
		margin-top: var(--space-1);
	}

	.ai-apps__name {
		font-weight: var(--weight-semibold);
		overflow-wrap: anywhere;
	}

	/* Never cut short: the end of a host name is the part that says whose it
	   is. */
	.ai-apps__fact.section-cell__sub {
		white-space: normal;
		overflow-wrap: anywhere;
	}

	.ai-apps__subtitle {
		color: var(--color-text-heading);
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
	}

	.ai-apps__created summary {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
		cursor: pointer;
	}

	.ai-apps__sample {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
		margin-top: var(--space-2);
	}

	/* Copied, not read: it scrolls inside its box and never widens the
	   dialog. */
	.ai-apps__sample pre {
		width: 100%;
		padding: var(--space-3);
		overflow-x: auto;
		border-radius: var(--radius-md);
		background: var(--color-bg-subtle);
		color: var(--color-text);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
	}
</style>
