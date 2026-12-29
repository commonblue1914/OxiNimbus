<script lang="ts">
	/**
	 * Admin › Policies: the built-in AI assistant, and the model that
	 * answers for it.
	 *
	 * Not tied to a vendor: the administrator says where a model is and
	 * which of the two usual exchanges it speaks. The examples name what
	 * people run, and nothing in the form depends on them.
	 *
	 * Unlike the cards beside it, this one has a Save button: an address
	 * typed halfway must not be stored, and must not be called.
	 *
	 * The key is write-only. The server says whether one is stored and
	 * never what it is, so the field is empty when the card opens; leaving
	 * it empty keeps the stored key.
	 */
	import { onMount } from 'svelte';
	import {
		fetchAiAssistantSettings,
		saveAiAssistantSettings,
		testAiAssistant,
		type AiAssistantSettingsDto,
		type SetAiAssistantSettingsDto
	} from '$lib/api/endpoints/aiAssistant';
	import Button from '$lib/components/Button.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { aiAssistant } from '$lib/stores/aiAssistant.svelte';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';

	type Style = SetAiAssistantSettingsDto['api_style'];
	type Protected = SetAiAssistantSettingsDto['protected_files'];

	const uid = $props.id();

	let settings = $state.raw<AiAssistantSettingsDto | null>(null);
	let loadError = $state<string | null>(null);
	let saveError = $state<string | null>(null);
	let saved = $state(false);
	let busy = $state(false);
	let tested = $state<{ ok: boolean; text: string } | null>(null);

	// The form, as typed.
	let enabled = $state(false);
	let apiStyle = $state<Style>('openai');
	let baseUrl = $state('');
	let model = $state('');
	let apiKey = $state('');
	let removeKey = $state(false);
	let protectedFiles = $state<Protected>('block');

	function fill(from: AiAssistantSettingsDto) {
		settings = from;
		enabled = from.enabled;
		apiStyle = from.api_style;
		baseUrl = from.base_url;
		model = from.model;
		apiKey = '';
		removeKey = false;
		protectedFiles = from.protected_files;
	}

	const changed = $derived(
		settings !== null &&
			(enabled !== settings.enabled ||
				apiStyle !== settings.api_style ||
				baseUrl.trim() !== settings.base_url ||
				model.trim() !== settings.model ||
				apiKey !== '' ||
				removeKey ||
				protectedFiles !== settings.protected_files)
	);
	/** The server refuses "on" without these; say so before it has to. */
	const incomplete = $derived(enabled && (baseUrl.trim() === '' || model.trim() === ''));

	/** The host that questions and file text would go to, as typed. */
	const host = $derived.by(() => {
		try {
			return new URL(baseUrl.trim()).host;
		} catch {
			return '';
		}
	});

	onMount(async () => {
		try {
			fill(await fetchAiAssistantSettings());
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (!settings || busy || incomplete) return;
		busy = true;
		saveError = null;
		saved = false;
		tested = null;
		try {
			const wanted: SetAiAssistantSettingsDto = {
				enabled,
				api_style: apiStyle,
				base_url: baseUrl.trim(),
				model: model.trim(),
				protected_files: protectedFiles
			};
			// Left out: keep the stored key. Empty: remove it.
			if (removeKey) wanted.api_key = '';
			else if (apiKey !== '') wanted.api_key = apiKey;
			fill(await saveAiAssistantSettings(wanted));
			aiAssistant.set(settings.available && settings.enabled);
			saved = true;
		} catch (err) {
			saveError = errorMessage(err);
		} finally {
			busy = false;
		}
	}

	function testText(reason: string | null | undefined): string {
		switch (reason) {
			case 'not_set_up':
				return t('admin.ai_assistant.test_not_set_up', 'Save an address and a model first.');
			case 'api_key_unreadable':
				return t(
					'admin.ai_assistant.key_unreadable',
					'The stored key can no longer be read by this server. Enter it again.'
				);
			case 'unauthorized':
				return t('admin.ai_assistant.test_unauthorized', 'The model refused the key.');
			case 'not_found':
				return t(
					'admin.ai_assistant.test_not_found',
					'Nothing answers at this address under this model name. Check both, and the kind of interface.'
				);
			case 'unreachable':
				return t(
					'admin.ai_assistant.test_unreachable',
					'The address could not be reached from the server.'
				);
			case 'timed_out':
				return t('admin.ai_assistant.test_timed_out', 'The model took too long to answer.');
			case 'address_not_allowed':
				return t('admin.ai_assistant.test_address', 'The server may not call this address.');
			case 'rate_limited':
				return t(
					'admin.ai_assistant.test_rate_limited',
					'The model takes no more requests right now. Try again later.'
				);
			default:
				return t(
					'admin.ai_assistant.test_failed',
					'The model answered, but not in a way the assistant understands. Check the kind of interface.'
				);
		}
	}

	async function test() {
		if (busy) return;
		busy = true;
		tested = null;
		saved = false;
		try {
			const result = await testAiAssistant();
			tested = result.ok
				? { ok: true, text: t('admin.ai_assistant.test_ok', 'The model answered.') }
				: { ok: false, text: testText(result.reason) };
		} catch (err) {
			tested = { ok: false, text: errorMessage(err) };
		} finally {
			busy = false;
		}
	}
</script>

{#snippet protectedOption(value: Protected, testid: string, text: string, hint: string)}
	<div class="assistant-card__option">
		<label class="section-check">
			<input
				type="radio"
				name="{uid}-protected"
				checked={protectedFiles === value}
				disabled={busy}
				aria-describedby="{uid}-{testid}"
				data-testid="admin-assistant-{testid}"
				onchange={() => (protectedFiles = value)}
			/>
			<span>{text}</span>
		</label>
		<p class="muted assistant-card__hint" id="{uid}-{testid}">{hint}</p>
	</div>
{/snippet}

<div class="section-card" data-testid="admin-assistant-card">
	<h2>{t('admin.ai_assistant.title', 'AI assistant')}</h2>
	<div class="assistant-card__intro">
		<p class="muted">
			{t(
				'admin.ai_assistant.hint',
				'Adds an assistant to the web app that answers people’s questions from the files they can open. It cannot change, delete or share anything, and it cannot read files shared for viewing only or files in encrypted vaults. You choose the AI model: one you run yourself, or a service such as OpenAI or Claude.'
			)}
		</p>
		<p class="muted">
			{t(
				'admin.ai_assistant.leaves',
				'Each question, and the text of the files the assistant reads to answer it, is sent to the address below. With a model you run yourself, that stays on your network. With a service, it goes to that company and their terms apply. The assistant stays off until you turn it on.'
			)}
		</p>
	</div>
	{#if loadError}
		<p class="section-result section-result--error" role="alert">{loadError}</p>
	{:else if !settings}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else}
		{#if !settings.available}
			<p class="section-result section-result--warn" data-testid="admin-assistant-unavailable">
				{t(
					'admin.ai_assistant.unavailable',
					{ setting: 'OXICLOUD_ENABLE_AI_ASSISTANT' },
					'Whoever runs this server has switched the AI assistant off for everyone, with the setting {{setting}}. What is saved here is kept, but does nothing until they switch it on.'
				)}
			</p>
		{/if}
		<form
			class="section-form assistant-card__form"
			onsubmit={save}
			data-testid="admin-assistant-form"
		>
			<label class="section-check">
				<input
					type="checkbox"
					data-testid="admin-assistant-checkbox"
					bind:checked={enabled}
					disabled={busy}
				/>
				<span>{t('admin.ai_assistant.enable', 'Turn the AI assistant on')}</span>
			</label>

			<label>
				<span>{t('admin.ai_assistant.style', 'Kind of interface')}</span>
				<select bind:value={apiStyle} disabled={busy} data-testid="admin-assistant-style">
					<option value="openai">
						{t(
							'admin.ai_assistant.style_openai',
							'Chat completions (Ollama, LM Studio, vLLM, OpenAI and most others)'
						)}
					</option>
					<option value="anthropic">
						{t('admin.ai_assistant.style_anthropic', 'Messages (Claude)')}
					</option>
				</select>
			</label>

			<label>
				<span>{t('admin.ai_assistant.address', 'Address of the model')}</span>
				<input
					type="text"
					inputmode="url"
					bind:value={baseUrl}
					disabled={busy}
					autocapitalize="off"
					autocomplete="off"
					spellcheck="false"
					placeholder={apiStyle === 'openai'
						? 'https://api.openai.com/v1'
						: 'https://api.anthropic.com'}
					aria-describedby="{uid}-address"
					data-testid="admin-assistant-address"
				/>
			</label>
			<p class="muted assistant-card__under" id="{uid}-address">
				{#if settings.local_addresses.length > 0}
					{t(
						'admin.ai_assistant.address_hint_local',
						{ list: settings.local_addresses.join(', ') },
						'A public address has to start with https://. On the server’s own network, these addresses are allowed: {{list}}'
					)}
				{:else}
					{t(
						'admin.ai_assistant.address_hint',
						{ setting: 'OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES' },
						'A public address has to start with https://. For a model on the server’s own network, such as Ollama, whoever runs this server first has to allow its address with the setting {{setting}}.'
					)}
				{/if}
			</p>

			<label>
				<span>{t('admin.ai_assistant.model', 'Name of the model')}</span>
				<input
					type="text"
					bind:value={model}
					disabled={busy}
					autocapitalize="off"
					autocomplete="off"
					spellcheck="false"
					data-testid="admin-assistant-model"
				/>
			</label>

			<label>
				<span>{t('admin.ai_assistant.key', 'Key (if the model needs one)')}</span>
				<input
					type="password"
					bind:value={apiKey}
					disabled={busy || removeKey}
					autocomplete="off"
					placeholder={settings.has_api_key
						? t('admin.ai_assistant.key_stored', 'A key is stored. Leave empty to keep it.')
						: ''}
					aria-describedby="{uid}-key"
					data-testid="admin-assistant-key"
				/>
			</label>
			<p class="muted assistant-card__under" id="{uid}-key">
				{t(
					'admin.ai_assistant.key_hint',
					'Stored encrypted and never shown again. It is removed when you change the address to another host, unless you enter a key with it.'
				)}
			</p>
			{#if settings.api_key_unreadable}
				<p class="section-result section-result--warn" data-testid="admin-assistant-key-unreadable">
					{t(
						'admin.ai_assistant.key_unreadable',
						'The stored key can no longer be read by this server. Enter it again.'
					)}
				</p>
			{/if}
			{#if settings.has_api_key}
				<label class="section-check">
					<input
						type="checkbox"
						bind:checked={removeKey}
						disabled={busy}
						data-testid="admin-assistant-remove-key"
					/>
					<span>{t('admin.ai_assistant.key_remove', 'Remove the stored key')}</span>
				</label>
			{/if}

			<fieldset class="assistant-card__group">
				<legend>
					{t('admin.ai_assistant.protected', 'Files that have to stay inside the organization')}
				</legend>
				{@render protectedOption(
					'block',
					'protected-block',
					t('admin.ai_assistant.protected_block', 'The assistant cannot read them (recommended)'),
					t(
						'admin.ai_assistant.protected_block_hint',
						'Files your data protection rules keep inside the organization are not sent to the model. Neither are files in drives that do not allow sharing, or sharing with people outside.'
					)
				)}
				{@render protectedOption(
					'allow',
					'protected-allow',
					t('admin.ai_assistant.protected_allow', 'The assistant can read them'),
					t(
						'admin.ai_assistant.protected_allow_hint',
						'For a model you run yourself. Data protection rules and the sharing rules of drives then keep nothing from the model.'
					)
				)}
			</fieldset>

			{#if enabled && host}
				<p class="section-result section-result--warn" data-testid="admin-assistant-goes-to">
					{t(
						'admin.ai_assistant.goes_to',
						{ host },
						'With this turned on, people’s questions and the text of the files the assistant reads are sent to {{host}}.'
					)}
				</p>
			{/if}
			{#if incomplete}
				<p class="muted" data-testid="admin-assistant-incomplete">
					{t(
						'admin.ai_assistant.incomplete',
						'To turn the assistant on, enter the address and the name of the model.'
					)}
				</p>
			{/if}
			{#if saveError}
				<p
					class="section-result section-result--error"
					role="alert"
					data-testid="admin-assistant-error"
				>
					{saveError}
				</p>
			{/if}
			{#if saved}
				<p
					class="section-result section-result--ok"
					role="status"
					data-testid="admin-assistant-saved"
				>
					{t('admin.ai_assistant.saved', 'Saved.')}
				</p>
			{/if}
			{#if tested}
				<p
					class="section-result {tested.ok ? 'section-result--ok' : 'section-result--error'}"
					role="status"
					data-testid="admin-assistant-tested"
				>
					{tested.text}
				</p>
			{/if}

			<div class="assistant-card__buttons">
				<Button
					variant="primary"
					type="submit"
					disabled={busy || !changed || incomplete}
					data-testid="admin-assistant-save"
				>
					{t('common.save', 'Save')}
				</Button>
				<Button
					disabled={busy || changed || !settings.available || settings.base_url === ''}
					title={changed
						? t('admin.ai_assistant.test_save_first', 'Save your changes first.')
						: undefined}
					data-testid="admin-assistant-test"
					onclick={() => void test()}
				>
					{t('admin.ai_assistant.test', 'Test the model')}
				</Button>
			</div>
			<p class="muted">
				{t(
					'admin.ai_assistant.test_hint',
					'The test sends one fixed sentence to the saved model and nothing of your organization.'
				)}
			</p>
		</form>
		{#if settings.updated_at}
			<p class="muted assistant-card__updated" data-testid="admin-assistant-updated">
				{t(
					'admin.ai_assistant.updated',
					{ date: formatDate(settings.updated_at) },
					'Last changed {{date}}'
				)}
			</p>
		{/if}
	{/if}
</div>

<style>
	.assistant-card__intro {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.assistant-card__form {
		margin-top: var(--space-4);
	}

	.assistant-card__group {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-width: 0;
		border: none;
	}

	.assistant-card__group legend {
		margin-bottom: var(--space-1);
		color: var(--color-text-heading);
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
	}

	/* Under the words of its control, not under the box. */
	.assistant-card__hint {
		padding-inline-start: var(--space-6);
	}

	/* Belongs to the field above it, not to the one below. */
	.assistant-card__under {
		margin-top: calc(var(--space-2) * -1);
		font-size: var(--text-sm);
	}

	.assistant-card__option input {
		accent-color: var(--color-accent);
	}

	.assistant-card__buttons {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.assistant-card__updated {
		margin-top: var(--space-3);
	}
</style>
