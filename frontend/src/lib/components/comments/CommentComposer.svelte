<script lang="ts">
	/**
	 * The text box for a comment, a reply, an edit, or a suggestion's note:
	 * a textarea that offers people to `@mention` as you type.
	 *
	 * Suggestions come from the same directory search as the share picker
	 * (`searchMentionCandidates`). Picking one writes `@username`, which is
	 * what the server reads; whether that person may see the file is the
	 * server's call when the comment is posted, and it answers with the names
	 * that reached nobody. Ctrl/⌘+Enter sends.
	 */
	import type { Snippet } from 'svelte';
	import { searchMentionCandidates, type MentionCandidate } from '$lib/api/endpoints/recipients';
	import { insertMention, mentionQueryAt } from '$lib/utils/comments';
	import { t } from '$lib/i18n/index.svelte';

	interface Props {
		value?: string;
		placeholder: string;
		submitLabel: string;
		busy?: boolean;
		/** Characters allowed; the server refuses more. */
		maxLength?: number;
		rows?: number;
		autofocus?: boolean;
		/** Sending an empty text is allowed (a suggestion's optional note). */
		allowEmpty?: boolean;
		/** Hold the send button for a reason outside this box (typing stays open). */
		submitDisabled?: boolean;
		onsubmit: (text: string) => void;
		oncancel?: () => void;
		/** Extra controls at the start of the button row (e.g. "Quote selection"). */
		extra?: Snippet;
		/** e2e prefix: `<testid>-input`, `<testid>-submit`, `<testid>-cancel`. */
		testid: string;
	}

	let {
		value = $bindable(''),
		placeholder,
		submitLabel,
		busy = false,
		maxLength = 10000,
		rows = 3,
		autofocus = false,
		allowEmpty = false,
		submitDisabled = false,
		onsubmit,
		oncancel,
		extra,
		testid
	}: Props = $props();

	const uid = $props.id();
	let textarea = $state<HTMLTextAreaElement | null>(null);
	let candidates = $state<MentionCandidate[]>([]);
	let active = $state(0);
	let mention = $state<{ start: number; query: string } | null>(null);
	let searchSeq = 0;
	let timer: ReturnType<typeof setTimeout> | null = null;

	const canSend = $derived(
		!busy && !submitDisabled && (allowEmpty || value.trim().length > 0) && value.length <= maxLength
	);
	const listOpen = $derived(mention !== null && candidates.length > 0);

	$effect(() => {
		if (autofocus && textarea) textarea.focus();
	});

	$effect(() => () => {
		if (timer) clearTimeout(timer);
	});

	function closeList() {
		mention = null;
		candidates = [];
		active = 0;
		searchSeq++;
	}

	function track() {
		if (!textarea) return;
		const caret = textarea.selectionStart ?? value.length;
		const found = mentionQueryAt(value, caret);
		if (!found || found.query.length === 0) {
			closeList();
			return;
		}
		mention = found;
		if (timer) clearTimeout(timer);
		const seq = ++searchSeq;
		timer = setTimeout(async () => {
			const list = await searchMentionCandidates(found.query);
			if (seq !== searchSeq) return;
			candidates = list;
			active = 0;
		}, 200);
	}

	function pick(c: MentionCandidate) {
		if (!textarea || !mention) return;
		const caret = textarea.selectionStart ?? value.length;
		const next = insertMention(value, mention.start, caret, c.username);
		value = next.text;
		closeList();
		const el = textarea;
		queueMicrotask(() => {
			el.focus();
			el.setSelectionRange(next.caret, next.caret);
		});
	}

	function send() {
		if (!canSend) return;
		closeList();
		onsubmit(value.trim());
	}

	function onKeydown(e: KeyboardEvent) {
		if (listOpen) {
			if (e.key === 'ArrowDown') {
				e.preventDefault();
				active = (active + 1) % candidates.length;
				return;
			}
			if (e.key === 'ArrowUp') {
				e.preventDefault();
				active = (active - 1 + candidates.length) % candidates.length;
				return;
			}
			if (e.key === 'Enter' || e.key === 'Tab') {
				e.preventDefault();
				pick(candidates[active]);
				return;
			}
			if (e.key === 'Escape') {
				// Close the list, not the viewer behind it.
				e.preventDefault();
				e.stopPropagation();
				closeList();
				return;
			}
		}
		if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
			e.preventDefault();
			send();
		}
	}
</script>

<div class="composer">
	<div class="composer__field">
		<textarea
			bind:this={textarea}
			bind:value
			class="composer__input"
			{rows}
			{placeholder}
			aria-label={placeholder}
			maxlength={maxLength}
			disabled={busy}
			role="combobox"
			aria-autocomplete="list"
			aria-expanded={listOpen}
			aria-controls="{uid}-mentions"
			aria-activedescendant={listOpen ? `${uid}-m${active}` : undefined}
			data-testid="{testid}-input"
			oninput={track}
			onclick={track}
			onkeyup={(e) => {
				if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') track();
			}}
			onkeydown={onKeydown}
			onblur={() => setTimeout(closeList, 150)}></textarea>
		{#if listOpen}
			<ul
				class="composer__list"
				id="{uid}-mentions"
				role="listbox"
				aria-label={t('comments.mention_people', 'People to mention')}
			>
				{#each candidates as c, i (c.id)}
					<li
						id="{uid}-m{i}"
						role="option"
						aria-selected={i === active}
						class="composer__option"
						class:composer__option--active={i === active}
						onmousedown={(e) => {
							e.preventDefault();
							pick(c);
						}}
					>
						<span class="composer__option-name">{c.label}</span>
						<span class="composer__option-user">@{c.username}</span>
					</li>
				{/each}
			</ul>
		{/if}
	</div>
	<div class="composer__actions">
		<div class="composer__extra">
			{#if extra}{@render extra()}{/if}
		</div>
		{#if oncancel}
			<button
				type="button"
				class="btn btn-secondary btn-sm"
				data-testid="{testid}-cancel"
				disabled={busy}
				onclick={oncancel}
			>
				{t('common.cancel', 'Cancel')}
			</button>
		{/if}
		<button
			type="button"
			class="btn btn-primary btn-sm"
			data-testid="{testid}-submit"
			disabled={!canSend}
			onclick={send}
		>
			{submitLabel}
		</button>
	</div>
</div>

<style>
	.composer {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
	}

	.composer__field {
		position: relative;
	}

	.composer__input {
		width: 100%;
		box-sizing: border-box;
		resize: vertical;
		min-height: 2.5rem;
		padding: 0.45rem 0.55rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		color: var(--color-text);
		font: inherit;
		font-size: var(--text-sm);
	}

	.composer__input:focus {
		outline: none;
		border-color: var(--color-accent);
		box-shadow: 0 0 0 2px var(--color-accent-ring);
	}

	.composer__list {
		position: absolute;
		left: 0;
		right: 0;
		top: 100%;
		z-index: 2;
		margin: 0.2rem 0 0;
		padding: 0.2rem 0;
		list-style: none;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		box-shadow: 0 4px 12px var(--color-shadow-sm);
		max-height: 12rem;
		overflow: auto;
	}

	.composer__option {
		display: flex;
		justify-content: space-between;
		gap: 0.5rem;
		padding: 0.35rem 0.6rem;
		cursor: pointer;
		font-size: var(--text-sm);
	}

	.composer__option--active {
		background: var(--color-accent-bg);
	}

	.composer__option-user {
		color: var(--color-text-muted);
	}

	.composer__actions {
		display: flex;
		align-items: center;
		gap: 0.4rem;
	}

	.composer__extra {
		flex: 1;
		display: flex;
		gap: 0.4rem;
		min-width: 0;
	}
</style>
