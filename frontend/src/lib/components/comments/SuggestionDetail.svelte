<script lang="ts">
	/**
	 * One suggested edit: who proposed it, what it changes (as a diff), how
	 * it stands against the file now, and the accept / reject / withdraw /
	 * update controls the caller may use.
	 *
	 * The server says how the suggestion stands (`merge`) and what the diff
	 * shows; this component only explains it. Accept and reject belong to
	 * people who may change the file (`canReview`); withdraw and update to
	 * the author. A refused accept is explained in place (the file changed
	 * on the same lines, someone saved meanwhile, or it is already settled),
	 * and the panel reloads the suggestion so what is shown is true again.
	 */
	import type { CommentPersonDto, SuggestionDetailDto } from '$lib/api/generated/openapi/types.gen';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { bodySegments, personName } from '$lib/utils/comments';
	import { formatBytes } from '$lib/utils/format';
	import { formatDate } from '$lib/utils/display';
	import { relativeTimeAgo } from '$lib/utils/time';
	import { t } from '$lib/i18n/index.svelte';

	interface Props {
		detail: SuggestionDetailDto;
		people: Map<string, CommentPersonDto>;
		meId: string | null;
		canReview: boolean;
		canSuggest: boolean;
		busy?: boolean;
		error?: string | null;
		onaccept: (note: string) => void;
		onreject: (note: string) => void;
		onwithdraw: () => void;
		onrevise: () => void;
		onback: () => void;
	}

	let {
		detail,
		people,
		meId,
		canReview,
		canSuggest,
		busy = false,
		error = null,
		onaccept,
		onreject,
		onwithdraw,
		onrevise,
		onback
	}: Props = $props();

	let note = $state('');

	const s = $derived(detail.suggestion);
	const formerAccount = $derived(t('comments.former_account', 'Former account'));
	const open = $derived(s.status === 'open');
	const mine = $derived(s.author_id === meId);
	const acceptable = $derived(
		open && !s.applying && ['up_to_date', 'clean', 'applied'].includes(detail.merge)
	);

	const mergeText = $derived.by((): { tone: 'ok' | 'warn' | 'info'; text: string } | null => {
		switch (detail.merge) {
			case 'up_to_date':
				return {
					tone: 'ok',
					text: t('suggestions.merge_up_to_date', 'Accepting puts this text in the file.')
				};
			case 'clean':
				return {
					tone: 'info',
					text: t(
						'suggestions.merge_clean',
						'The file changed since this was written. Accepting keeps both: the diff shows what it would change now.'
					)
				};
			case 'conflict':
				return {
					tone: 'warn',
					text: t(
						'suggestions.merge_conflict',
						'The file changed on the same lines since this was written. The author needs to update the suggestion before it can be accepted.'
					)
				};
			case 'base_gone':
				return {
					tone: 'warn',
					text: t(
						'suggestions.merge_base_gone',
						'The version this was written on is no longer kept, so the changes cannot be merged. The author needs to update the suggestion.'
					)
				};
			case 'applied':
				return {
					tone: 'info',
					text: t(
						'suggestions.merge_applied',
						'The file already holds this text. Accepting closes the suggestion without changing the file.'
					)
				};
			case 'unsupported':
				return {
					tone: 'warn',
					text: t('suggestions.merge_unsupported', 'This file can no longer take suggested edits.')
				};
			default:
				return null;
		}
	});

	const statusLabel = $derived.by(() => {
		switch (s.status) {
			case 'open':
				return t('suggestions.status_open', 'Open');
			case 'accepted':
				return s.merged
					? t('suggestions.status_accepted_merged', 'Accepted (merged)')
					: t('suggestions.status_accepted', 'Accepted');
			case 'rejected':
				return t('suggestions.status_rejected', 'Rejected');
			case 'withdrawn':
				return t('suggestions.status_withdrawn', 'Withdrawn');
			default:
				return s.status;
		}
	});
</script>

<div class="sugg" data-testid="suggestion-detail" data-suggestion-id={s.id}>
	<button type="button" class="sugg__back" data-testid="suggestion-back-btn" onclick={onback}>
		<Icon name="chevron-left" />
		{t('suggestions.all', 'All suggestions')}
	</button>

	<div class="sugg__head">
		<span class="sugg__author">{personName(people.get(s.author_id), formerAccount)}</span>
		<span class="sugg__status sugg__status--{s.status}" data-testid="suggestion-status">
			{statusLabel}
		</span>
		<time class="sugg__time" datetime={s.created_at} title={formatDate(s.created_at)}>
			{relativeTimeAgo(s.created_at)}
		</time>
		<span class="sugg__time">{formatBytes(s.proposed_size)}</span>
	</div>
	{#if s.summary}
		<p class="sugg__summary">
			{#each bodySegments(s.summary, s.mentions, people) as seg, i (i)}
				{#if seg.kind === 'mention'}
					<span class="sugg__mention">{seg.text}</span>
				{:else}{seg.text}{/if}
			{/each}
		</p>
	{/if}

	{#if !open && s.decided_at}
		<p class="sugg__decision" data-testid="suggestion-decision">
			{s.status === 'withdrawn'
				? t(
						'suggestions.withdrawn_when',
						{ when: relativeTimeAgo(s.decided_at) },
						'Withdrawn {{when}}'
					)
				: t(
						'suggestions.decided_by',
						{
							name: personName(s.decided_by ? people.get(s.decided_by) : undefined, formerAccount),
							when: relativeTimeAgo(s.decided_at)
						},
						'Decided by {{name}} {{when}}'
					)}
			{#if s.decision_note}
				<span class="sugg__note">“{s.decision_note}”</span>
			{/if}
		</p>
	{/if}

	{#if open && s.applying}
		<p class="sugg__banner sugg__banner--info" role="status">
			{t('suggestions.applying', 'Someone is accepting this suggestion right now.')}
		</p>
	{:else if open && mergeText}
		<p class="sugg__banner sugg__banner--{mergeText.tone}" data-testid="suggestion-merge-state">
			{mergeText.text}
		</p>
	{/if}

	<div class="sugg__diff" data-testid="suggestion-diff">
		{#if detail.diff.length === 0}
			<p class="sugg__empty">{t('suggestions.no_changes', 'No differences to show.')}</p>
		{/if}
		{#each detail.diff as hunk, h (h)}
			<div class="sugg__hunk">
				<div class="sugg__hunk-head">
					@@ -{hunk.old_start},{hunk.old_lines} +{hunk.new_start},{hunk.new_lines} @@
				</div>
				{#each hunk.lines as line, i (i)}
					<div class="sugg__line sugg__line--{line.kind}">
						<span class="sugg__sign" aria-hidden="true"
							>{line.kind === 'add' ? '+' : line.kind === 'remove' ? '−' : ' '}</span
						><span class="sr-only"
							>{line.kind === 'add'
								? t('suggestions.line_added', 'Added:')
								: line.kind === 'remove'
									? t('suggestions.line_removed', 'Removed:')
									: ''}</span
						>{line.text}
					</div>
				{/each}
			</div>
		{/each}
		{#if detail.diff_truncated}
			<p class="sugg__empty">
				{t('suggestions.diff_truncated', 'The diff is too long to show in full.')}
			</p>
		{/if}
	</div>

	{#if error}
		<p class="form-error" role="alert" data-testid="suggestion-error">{error}</p>
	{/if}

	{#if open}
		{#if canReview}
			<textarea
				class="sugg__note-input"
				rows="2"
				maxlength="2000"
				bind:value={note}
				disabled={busy}
				placeholder={t('suggestions.note_placeholder', 'A word to the author (optional)')}
				aria-label={t('suggestions.note_placeholder', 'A word to the author (optional)')}
				data-testid="suggestion-note-input"></textarea>
		{/if}
		<div class="sugg__actions">
			{#if mine && canSuggest}
				<button
					type="button"
					class="btn btn-secondary btn-sm"
					data-testid="suggestion-revise-btn"
					disabled={busy || s.applying}
					onclick={onrevise}
				>
					<Icon name="pen" />
					{t('suggestions.update', 'Update')}
				</button>
			{/if}
			{#if mine}
				<ConfirmButton
					class="btn btn-secondary btn-sm"
					disabled={busy || s.applying}
					data-testid="suggestion-withdraw-btn"
					onconfirm={onwithdraw}
				>
					{t('suggestions.withdraw', 'Withdraw')}
				</ConfirmButton>
			{/if}
			<span class="sugg__spacer"></span>
			{#if canReview}
				<button
					type="button"
					class="btn btn-secondary btn-sm"
					data-testid="suggestion-reject-btn"
					disabled={busy || s.applying}
					onclick={() => onreject(note)}
				>
					<Icon name="times" />
					{t('suggestions.reject', 'Reject')}
				</button>
				<button
					type="button"
					class="btn btn-primary btn-sm"
					data-testid="suggestion-accept-btn"
					disabled={busy || !acceptable}
					onclick={() => onaccept(note)}
				>
					<Icon name="check" />
					{t('suggestions.accept', 'Accept')}
				</button>
			{/if}
		</div>
	{/if}
</div>

<style>
	.sugg {
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
		min-height: 0;
	}

	.sugg__back {
		align-self: flex-start;
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		padding: 0;
		border: none;
		background: none;
		color: var(--color-accent-text);
		font-size: var(--text-sm);
		cursor: pointer;
	}

	.sugg__head {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.45rem;
	}

	.sugg__author {
		font-weight: var(--weight-semibold, 600);
		color: var(--color-text-heading);
	}

	.sugg__time {
		font-size: var(--text-xs);
		color: var(--color-text-muted);
	}

	.sugg__status {
		font-size: var(--text-xs);
		padding: 0 0.4rem;
		border-radius: var(--radius-sm, 4px);
		background: var(--color-bg-muted);
		color: var(--color-text-muted);
	}

	.sugg__status--open {
		background: var(--color-info-bg);
		color: var(--color-info-text);
	}

	.sugg__status--accepted {
		background: var(--color-success-bg);
		color: var(--color-success-text);
	}

	.sugg__status--rejected {
		background: var(--color-error-bg);
		color: var(--color-error-text);
	}

	.sugg__summary,
	.sugg__decision {
		margin: 0;
		font-size: var(--text-sm);
		color: var(--color-text);
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.sugg__decision {
		color: var(--color-text-muted);
	}

	.sugg__note {
		display: block;
		margin-top: 0.2rem;
		font-style: italic;
	}

	.sugg__mention {
		color: var(--color-accent-text);
		font-weight: var(--weight-semibold, 600);
	}

	.sugg__banner {
		margin: 0;
		padding: 0.45rem 0.6rem;
		border-radius: var(--radius-md);
		font-size: var(--text-sm);
	}

	.sugg__banner--ok {
		background: var(--color-success-bg);
		color: var(--color-success-text);
	}

	.sugg__banner--info {
		background: var(--color-info-bg);
		color: var(--color-info-text);
	}

	.sugg__banner--warn {
		background: var(--color-warning-bg);
		color: var(--color-warning-text);
	}

	.sugg__diff {
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		overflow: auto;
		max-height: 24rem;
		font-family: var(--font-mono, monospace);
		font-size: var(--text-xs);
		background: var(--color-bg-surface);
	}

	.sugg__hunk-head {
		padding: 0.2rem 0.5rem;
		background: var(--color-bg-muted);
		color: var(--color-text-muted);
	}

	.sugg__line {
		padding: 0 0.5rem;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
		color: var(--color-text);
	}

	.sugg__line--add {
		background: var(--color-success-bg);
		color: var(--color-success-text);
	}

	.sugg__line--remove {
		background: var(--color-error-bg);
		color: var(--color-error-text);
	}

	.sugg__sign {
		display: inline-block;
		width: 1.2em;
		user-select: none;
	}

	.sugg__empty {
		margin: 0;
		padding: 0.5rem;
		color: var(--color-text-muted);
		font-family: inherit;
	}

	.sugg__note-input {
		width: 100%;
		box-sizing: border-box;
		resize: vertical;
		padding: 0.45rem 0.55rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		color: var(--color-text);
		font: inherit;
		font-size: var(--text-sm);
	}

	.sugg__actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}

	.sugg__spacer {
		flex: 1;
	}
</style>
