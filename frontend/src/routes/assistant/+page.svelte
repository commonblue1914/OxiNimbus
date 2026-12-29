<script lang="ts">
	/**
	 * The built-in AI assistant: questions about one's files, answered by
	 * the model the organization's administrator set up.
	 *
	 * The conversation lives in this page and nowhere else: the server
	 * keeps none, so every question goes with what was said before, and a
	 * reload starts over. The page says so, and says where questions go.
	 *
	 * An answer is shown as plain text. What a model writes can come from
	 * a file somebody else wrote, so nothing in it is drawn as a link, a
	 * picture or markup; the files it read are listed by the SERVER, and
	 * only those are links.
	 */
	import { onDestroy, onMount, tick } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import {
		MAX_QUESTION_CHARS,
		askAiAssistant,
		fetchAiAssistant,
		sourcePath,
		type AiAssistantDto,
		type AiAssistantEventDto,
		type AiAssistantMessageDto,
		type AiAssistantSourceDto
	} from '$lib/api/endpoints/aiAssistant';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { aiAssistant } from '$lib/stores/aiAssistant.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { errorMessage } from '$lib/utils/errors';

	type Outcome = Extract<AiAssistantEventDto, { type: 'answer' }>['outcome'];

	interface Entry {
		id: number;
		role: 'user' | 'assistant';
		text: string;
		sources: AiAssistantSourceDto[];
		outcome?: Outcome;
		/** Not part of the conversation: a failure, shown where it happened. */
		failed?: string;
	}

	const uid = $props.id();

	let about = $state.raw<AiAssistantDto | null>(null);
	let loadError = $state<string | null>(null);
	let entries = $state.raw<Entry[]>([]);
	let question = $state('');
	/** What the assistant is doing right now, or `null` when it is not. */
	let working = $state<string | null>(null);
	let stopper: AbortController | null = null;
	let nextId = 0;
	let input = $state<HTMLTextAreaElement | null>(null);
	let end = $state<HTMLElement | null>(null);

	const tooLong = $derived([...question].length > MAX_QUESTION_CHARS);
	const canAsk = $derived(working === null && question.trim() !== '' && !tooLong);

	onMount(async () => {
		if (!session.loaded) await session.load();
		// The server refuses guests; the page says so instead of asking.
		if (session.isExternalUser) return;
		try {
			about = await fetchAiAssistant();
			aiAssistant.set(about.enabled);
		} catch (e) {
			loadError = errorMessage(e);
		}
	});

	onDestroy(() => stopper?.abort());

	function stepText(event: AiAssistantEventDto): string | null {
		switch (event.type) {
			case 'searching':
				return t('assistant.searching', { query: event.query }, 'Searching for “{{query}}”…');
			case 'listing':
				return t('assistant.listing', 'Looking through folders…');
			case 'reading':
				return t('assistant.reading', { name: event.title }, 'Reading {{name}}…');
			default:
				return null;
		}
	}

	/** The server's `reason` of an `error` event, in words. */
	function reasonText(reason: string): string {
		switch (reason) {
			case 'unauthorized':
			case 'not_found':
			case 'address_not_allowed':
			case 'rejected':
				return t(
					'assistant.error_setup',
					'The AI model refused the request. Your administrator has to check its settings.'
				);
			case 'unreachable':
				return t(
					'assistant.error_unreachable',
					'The AI model could not be reached. Try again in a moment.'
				);
			case 'timed_out':
			case 'took_too_long':
				return t('assistant.error_slow', 'The AI model took too long to answer. Try again.');
			case 'rate_limited':
				return t(
					'assistant.error_model_busy',
					'The AI model is busy and takes no more questions right now. Try again in a moment.'
				);
			default:
				return t('assistant.error_failed', 'The AI model did not give a usable answer. Try again.');
		}
	}

	/** A refusal before anything was asked. */
	function refusalText(e: unknown): string {
		if (e instanceof ApiError) {
			if (e.errorType === 'AiAssistantOff') {
				return t('assistant.off', 'Your organization has not set up an AI assistant.');
			}
			if (e.errorType === 'AiAssistantBusy') {
				return t('assistant.busy', 'Your last question is still being answered.');
			}
			if (e.status === 429) {
				return t('assistant.too_many', 'Too many questions at once. Try again in a minute.');
			}
		}
		return errorMessage(e);
	}

	function outcomeNote(outcome: Outcome | undefined): string | null {
		switch (outcome) {
			case 'refused':
				return t('assistant.outcome_refused', 'The AI model declined to answer this.');
			case 'cut_off':
				return t('assistant.outcome_cut_off', 'The answer was cut off because it got too long.');
			case 'gave_up':
				return t(
					'assistant.outcome_gave_up',
					'The assistant did not get to an answer. Try a more specific question.'
				);
			default:
				return null;
		}
	}

	async function scrollDown() {
		await tick();
		end?.scrollIntoView?.({ block: 'end' });
	}

	async function ask(e?: SubmitEvent) {
		e?.preventDefault();
		if (!canAsk) return;
		const asked = question.trim();
		question = '';
		// What went wrong before is not part of what the model is told.
		const said: AiAssistantMessageDto[] = entries
			.filter((entry) => !entry.failed && entry.text !== '')
			.map(({ role, text }) => ({ role, text }));
		// A conversation takes turns. After a question that got no answer,
		// the new one replaces it.
		while (said.at(-1)?.role === 'user') said.pop();
		entries = [...entries, { id: nextId++, role: 'user', text: asked, sources: [] }];
		working = t('assistant.thinking', 'Thinking…');
		void scrollDown();

		const mine = new AbortController();
		stopper = mine;
		let ended = false;
		try {
			await askAiAssistant(
				[...said, { role: 'user', text: asked }],
				(event) => {
					if (mine.signal.aborted) return;
					if (event.type === 'answer') {
						ended = true;
						entries = [
							...entries,
							{
								id: nextId++,
								role: 'assistant',
								text: event.text,
								sources: event.sources,
								outcome: event.outcome
							}
						];
					} else if (event.type === 'error') {
						ended = true;
						fail(reasonText(event.reason));
					} else {
						working = stepText(event) ?? working;
					}
					void scrollDown();
				},
				mine.signal
			);
			if (!ended && !mine.signal.aborted) fail(reasonText('failed'));
		} catch (err) {
			if (!mine.signal.aborted) fail(refusalText(err));
		} finally {
			if (stopper === mine) {
				stopper = null;
				working = null;
				await tick();
				input?.focus();
			}
		}
	}

	function fail(text: string) {
		entries = [
			...entries,
			{ id: nextId++, role: 'assistant', text: '', sources: [], failed: text }
		];
	}

	function stop() {
		stopper?.abort();
		stopper = null;
		working = null;
		fail(t('assistant.stopped', 'Stopped.'));
	}

	function startOver() {
		stopper?.abort();
		stopper = null;
		working = null;
		entries = [];
		input?.focus();
	}

	function onKeydown(e: KeyboardEvent) {
		// Enter sends; Shift+Enter is a new line. Not while a word is being
		// composed (Japanese, Chinese, Korean input ends it with Enter).
		if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
			e.preventDefault();
			void ask();
		}
	}
</script>

<svelte:head>
	<title>{t('assistant.title', 'Assistant')}</title>
</svelte:head>

<ContentSection title={t('assistant.title', 'Assistant')}>
	{#snippet actions()}
		{#if entries.length > 0}
			<Button small icon="plus" data-testid="assistant-new" onclick={startOver}>
				{t('assistant.new', 'New conversation')}
			</Button>
		{/if}
	{/snippet}

	{#if session.isExternalUser}
		<EmptyState
			icon="comments"
			title={t('assistant.guest_title', 'Not available for guests')}
			hint={t('assistant.guest_body', 'The assistant is for members of the organization.')}
		/>
	{:else if loadError}
		<p class="section-result section-result--error" role="alert">{loadError}</p>
	{:else if !about}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if !about.enabled}
		<EmptyState
			icon="comments"
			title={t('assistant.off_title', 'No assistant here yet')}
			hint={t(
				'assistant.off_body',
				'Your organization has not set up an AI assistant. An administrator can do that under Administration, Policies.'
			)}
		/>
	{:else}
		<div class="assistant" data-testid="assistant">
			<p class="muted assistant__where" data-testid="assistant-where">
				{t(
					'assistant.where',
					{ host: about.host, model: about.model },
					'Your questions, and the text of the files the assistant reads to answer them, are sent to the AI model “{{model}}” at {{host}}. It can read only what you can open, and it cannot change anything. Conversations are not saved: they are gone when you leave this page.'
				)}
			</p>

			<div class="assistant__talk" role="log" aria-live="polite" data-testid="assistant-talk">
				{#if entries.length === 0}
					<p class="muted assistant__hint">
						{t(
							'assistant.hint',
							'Ask about what is in your files, for example “What did we agree on in the March meeting notes?”'
						)}
					</p>
				{/if}
				{#each entries as entry (entry.id)}
					{@const note = outcomeNote(entry.outcome)}
					<div
						class="assistant__entry assistant__entry--{entry.role}"
						class:assistant__entry--failed={entry.failed}
						data-testid="assistant-{entry.failed ? 'failure' : entry.role}"
					>
						<span class="assistant__who">
							{entry.role === 'user'
								? t('assistant.you', 'You')
								: t('assistant.assistant', 'Assistant')}
						</span>
						{#if entry.failed}
							<p class="assistant__text" role="alert">{entry.failed}</p>
						{:else}
							{#if entry.text}
								<!-- Text, never markup: see the note at the top. -->
								<p class="assistant__text">{entry.text}</p>
							{/if}
							{#if note}
								<p class="muted assistant__note" data-testid="assistant-outcome">{note}</p>
							{/if}
							{#if entry.sources.length > 0}
								<div class="assistant__sources" data-testid="assistant-sources">
									<span class="assistant__sources-label">
										{t('assistant.sources', 'Files read for this answer:')}
									</span>
									<ul class="assistant__source-list">
										{#each entry.sources as source (source.id)}
											{@const path = sourcePath(source)}
											<li>
												<Icon name="file" />
												{#if path}
													<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a path the server built for this app -->
													<a href={path}>{source.title}</a>
												{:else}
													<span>{source.title}</span>
												{/if}
											</li>
										{/each}
									</ul>
								</div>
							{/if}
						{/if}
					</div>
				{/each}
				{#if working !== null}
					<p class="muted assistant__working" data-testid="assistant-working">{working}</p>
				{/if}
				<div bind:this={end}></div>
			</div>

			<form class="assistant__ask" onsubmit={ask} data-testid="assistant-form">
				<label class="assistant__label" for="{uid}-question">
					{t('assistant.question_label', 'Your question')}
				</label>
				<textarea
					id="{uid}-question"
					class="assistant__input"
					rows="3"
					bind:this={input}
					bind:value={question}
					aria-invalid={tooLong ? 'true' : undefined}
					aria-describedby={tooLong ? `${uid}-long` : undefined}
					data-testid="assistant-input"
					onkeydown={onKeydown}></textarea>
				{#if tooLong}
					<p id="{uid}-long" class="section-result section-result--error" role="alert">
						{t(
							'assistant.too_long',
							{ max: MAX_QUESTION_CHARS },
							'A question can be up to {{max}} characters long.'
						)}
					</p>
				{/if}
				<div class="assistant__buttons">
					{#if working !== null}
						<Button small data-testid="assistant-stop" onclick={stop}>
							{t('assistant.stop', 'Stop')}
						</Button>
					{/if}
					<Button
						variant="primary"
						type="submit"
						icon="paper-plane"
						disabled={!canAsk}
						data-testid="assistant-send"
					>
						{t('assistant.send', 'Ask')}
					</Button>
				</div>
			</form>
		</div>
	{/if}
</ContentSection>

<style>
	.assistant {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		max-width: 48rem;
		padding: var(--space-4);
	}

	.assistant__talk {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.assistant__entry {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: var(--space-3);
		border: 1px solid var(--color-border-faint);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
	}

	.assistant__entry--user {
		background: var(--color-bg-subtle);
	}

	.assistant__entry--failed {
		border-color: var(--color-danger-text);
	}

	.assistant__who {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
		font-weight: var(--weight-semibold);
	}

	.assistant__text {
		color: var(--color-text);
		overflow-wrap: anywhere;
		white-space: pre-wrap;
	}

	.assistant__sources {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-top: var(--space-2);
		padding-top: var(--space-2);
		border-top: 1px solid var(--color-border-faint);
		font-size: var(--text-sm);
	}

	.assistant__sources-label {
		color: var(--color-text-secondary);
	}

	.assistant__source-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		list-style: none;
	}

	.assistant__source-list li {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.assistant__source-list a {
		color: var(--color-accent);
	}

	.assistant__ask {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.assistant__label {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
	}

	.assistant__input {
		width: 100%;
		min-width: 0;
		padding: var(--space-2);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		color: var(--color-text);
		font: inherit;
		resize: vertical;
	}

	.assistant__buttons {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
	}
</style>
