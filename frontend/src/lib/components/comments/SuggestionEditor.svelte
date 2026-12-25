<script lang="ts">
	/**
	 * Write or update a suggested edit: the file's whole text to change, and
	 * an optional note saying what and why (which may `@mention` people).
	 *
	 * The text starts as the file's content (a new suggestion) or as the
	 * server's merge with the file now (updating one that fell behind, with
	 * conflict markers where both sides changed the same lines). `baseHash`
	 * travels with it unchanged: it is what the suggestion says it was
	 * written against, and what the server merges from.
	 *
	 * A plain textarea, on purpose: suggestions cover any text file, and the
	 * collaborative editor would make the edit live for everyone, which is
	 * exactly what a suggestion is not.
	 */
	import CommentComposer from '$lib/components/comments/CommentComposer.svelte';
	import { lineEnding, utf8Size, withLineEnding } from '$lib/utils/comments';
	import { t } from '$lib/i18n/index.svelte';

	/** The server's cap on a suggestion's text (`MAX_TEXT_BYTES`). */
	const MAX_BYTES = 1024 * 1024;

	interface Props {
		initialText: string;
		baseHash: string;
		initialSummary?: string;
		submitLabel: string;
		busy?: boolean;
		/** Shown above the text (e.g. how to read conflict markers). */
		notice?: string | null;
		error?: string | null;
		/**
		 * Hold the send button until the text differs from where it started.
		 * Right for a new suggestion (proposing the file as it is would be
		 * refused); off when updating one, where accepting the server's
		 * merge as it stands, or changing only the note, is an update.
		 */
		requireChange?: boolean;
		onsubmit: (draft: { proposedText: string; summary: string; baseHash: string }) => void;
		oncancel: () => void;
	}

	let {
		initialText,
		baseHash,
		initialSummary = '',
		submitLabel,
		busy = false,
		notice = null,
		error = null,
		requireChange = true,
		onsubmit,
		oncancel
	}: Props = $props();

	// The text is edited locally; the props only seed it.
	// svelte-ignore state_referenced_locally
	let text = $state(initialText);
	// svelte-ignore state_referenced_locally
	let summary = $state(initialSummary);
	// svelte-ignore state_referenced_locally
	const eol = lineEnding(initialText);

	const proposed = $derived(withLineEnding(text, eol));
	const tooBig = $derived(utf8Size(proposed) > MAX_BYTES);
	const unchanged = $derived(proposed === initialText);
	const conflictMarkers = $derived(/^(<<<<<<<|>>>>>>>) /m.test(text));
</script>

<div class="sugg-editor" data-testid="suggestion-editor">
	{#if notice}
		<p class="sugg-editor__notice">{notice}</p>
	{/if}
	<label class="sugg-editor__label" for="sugg-editor-text">
		{t('suggestions.text_label', 'The text you propose')}
	</label>
	<textarea
		id="sugg-editor-text"
		class="sugg-editor__text"
		bind:value={text}
		spellcheck="false"
		disabled={busy}
		data-testid="suggestion-editor-text"></textarea>
	{#if tooBig}
		<p class="form-error" role="alert">
			{t('suggestions.too_big', 'A suggestion can hold at most 1 MB of text.')}
		</p>
	{:else if conflictMarkers}
		<p class="sugg-editor__warn" role="status">
			{t(
				'suggestions.markers_left',
				'The text still has conflict markers (<<<<<<< or >>>>>>>). Remove them unless you mean to propose them.'
			)}
		</p>
	{/if}
	{#if error}
		<p class="form-error" role="alert" data-testid="suggestion-editor-error">{error}</p>
	{/if}
	<CommentComposer
		bind:value={summary}
		placeholder={t('suggestions.summary_placeholder', 'What does it change, and why? (optional)')}
		{submitLabel}
		{busy}
		submitDisabled={tooBig || (requireChange && unchanged)}
		maxLength={2000}
		rows={2}
		allowEmpty
		testid="suggestion-editor-summary"
		onsubmit={(s) => onsubmit({ proposedText: proposed, summary: s, baseHash })}
		{oncancel}
	/>
</div>

<style>
	.sugg-editor {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		min-height: 0;
		flex: 1;
	}

	.sugg-editor__notice,
	.sugg-editor__warn {
		margin: 0;
		padding: 0.45rem 0.6rem;
		border-radius: var(--radius-md);
		font-size: var(--text-sm);
	}

	.sugg-editor__notice {
		background: var(--color-info-bg);
		color: var(--color-info-text);
	}

	.sugg-editor__warn {
		background: var(--color-warning-bg);
		color: var(--color-warning-text);
	}

	.sugg-editor__label {
		font-size: var(--text-sm);
		font-weight: var(--weight-semibold, 600);
		color: var(--color-text-heading);
	}

	.sugg-editor__text {
		flex: 1;
		min-height: 14rem;
		width: 100%;
		box-sizing: border-box;
		resize: vertical;
		padding: 0.5rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		color: var(--color-text);
		font-family: var(--font-mono, monospace);
		font-size: var(--text-sm);
		tab-size: 4;
	}

	.sugg-editor__text:focus {
		outline: none;
		border-color: var(--color-accent);
		box-shadow: 0 0 0 2px var(--color-accent-ring);
	}
</style>
