<script lang="ts">
	/**
	 * One discussion thread on a file: what it points at, its comments, and
	 * the reply, edit, delete and resolve controls the caller may use.
	 *
	 * The server says what the caller may do (`canComment`, `canModerate`)
	 * and refuses anything else, so the buttons follow its answer rather than
	 * re-deriving the rules: a comment's author may edit and delete it while
	 * they may still comment; a moderator (someone who may manage the file)
	 * may delete anyone's. The panel runs the calls; a failure is shown here,
	 * next to what failed, and a typed reply is kept.
	 */
	import type {
		CommentDto,
		CommentPersonDto,
		CommentThreadDto
	} from '$lib/api/generated/openapi/types.gen';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import CommentComposer from '$lib/components/comments/CommentComposer.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { bodySegments, personName } from '$lib/utils/comments';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';
	import { relativeTimeAgo } from '$lib/utils/time';
	import { t } from '$lib/i18n/index.svelte';

	interface Props {
		thread: CommentThreadDto;
		people: Map<string, CommentPersonDto>;
		meId: string | null;
		canComment: boolean;
		canModerate: boolean;
		onreply: (threadId: string, text: string) => Promise<void>;
		onedit: (commentId: string, text: string) => Promise<void>;
		ondelete: (commentId: string) => Promise<void>;
		onresolve: (threadId: string, resolved: boolean) => Promise<void>;
	}

	let {
		thread,
		people,
		meId,
		canComment,
		canModerate,
		onreply,
		onedit,
		ondelete,
		onresolve
	}: Props = $props();

	let replying = $state(false);
	let replyText = $state('');
	let editingId = $state<string | null>(null);
	let editText = $state('');
	let busy = $state(false);
	let error = $state<string | null>(null);

	const formerAccount = $derived(t('comments.former_account', 'Former account'));
	const comments = $derived([thread.root, ...thread.replies]);
	const anchorLabel = $derived.by(() => {
		const a = thread.anchor;
		if (a.page) return t('comments.anchor_page', { page: a.page }, 'Page {{page}}');
		if (a.start_line && a.end_line && a.end_line !== a.start_line)
			return t(
				'comments.anchor_lines',
				{ start: a.start_line, end: a.end_line },
				'Lines {{start}}–{{end}}'
			);
		if (a.start_line) return t('comments.anchor_line', { line: a.start_line }, 'Line {{line}}');
		return null;
	});

	async function run(task: () => Promise<void>): Promise<boolean> {
		busy = true;
		error = null;
		try {
			await task();
			return true;
		} catch (e) {
			error = errorMessage(e);
			return false;
		} finally {
			busy = false;
		}
	}

	async function sendReply(text: string) {
		if (await run(() => onreply(thread.id, text))) {
			replyText = '';
			replying = false;
		}
	}

	async function saveEdit(id: string, text: string) {
		if (await run(() => onedit(id, text))) editingId = null;
	}

	function mayEdit(c: CommentDto): boolean {
		return canComment && !c.deleted && c.author_id === meId;
	}

	function mayDelete(c: CommentDto): boolean {
		if (c.deleted) return false;
		return (canComment && c.author_id === meId) || canModerate;
	}
</script>

<article
	class="thread"
	class:thread--resolved={thread.resolved}
	data-testid="comment-thread"
	data-thread-id={thread.id}
>
	{#if thread.anchor.quote || anchorLabel}
		<div class="thread__anchor">
			{#if anchorLabel}<span class="thread__where">{anchorLabel}</span>{/if}
			{#if thread.anchor.quote}
				<blockquote class="thread__quote">{thread.anchor.quote}</blockquote>
			{/if}
		</div>
	{/if}
	{#if thread.version.state === 'earlier'}
		<p class="thread__note" data-testid="comment-thread-earlier">
			<Icon name="clock" />
			{t(
				'comments.on_earlier_version',
				{ date: formatDate(thread.version.modified_at ?? null) },
				'Written on an earlier version ({{date}})'
			)}
		</p>
	{:else if thread.version.state === 'gone'}
		<p class="thread__note" data-testid="comment-thread-gone">
			<Icon name="clock" />
			{t('comments.on_gone_version', 'Written on a version that is no longer kept')}
		</p>
	{/if}

	<ol class="thread__comments">
		{#each comments as c (c.id)}
			{@const who = people.get(c.author_id)}
			<li class="comment" data-testid="comment" data-comment-id={c.id}>
				<div class="comment__head">
					<span class="comment__author">{personName(who, formerAccount)}</span>
					{#if who?.is_external}
						<span class="comment__badge">{t('comments.guest', 'Guest')}</span>
					{/if}
					<time class="comment__time" datetime={c.created_at} title={formatDate(c.created_at)}>
						{relativeTimeAgo(c.created_at)}
					</time>
					{#if c.edited_at && !c.deleted}
						<span class="comment__time" title={formatDate(c.edited_at)}>
							{t('comments.edited', '(edited)')}
						</span>
					{/if}
				</div>
				{#if c.deleted}
					<p class="comment__body comment__body--deleted">
						{c.moderated
							? t('comments.removed_by_moderator', 'Removed by a moderator')
							: t('comments.deleted', 'Deleted')}
					</p>
				{:else if editingId === c.id}
					<CommentComposer
						bind:value={editText}
						placeholder={t('comments.edit_placeholder', 'Edit your comment')}
						submitLabel={t('common.save', 'Save')}
						{busy}
						autofocus
						testid="comment-edit"
						onsubmit={(text) => saveEdit(c.id, text)}
						oncancel={() => (editingId = null)}
					/>
				{:else}
					<p class="comment__body">
						{#each bodySegments(c.body, c.mentions, people) as seg, i (i)}
							{#if seg.kind === 'mention'}
								<span class="comment__mention">{seg.text}</span>
							{:else}{seg.text}{/if}
						{/each}
					</p>
					{#if mayEdit(c) || mayDelete(c)}
						<div class="comment__actions">
							{#if mayEdit(c)}
								<button
									type="button"
									class="comment__action"
									data-testid="comment-edit-btn"
									disabled={busy}
									onclick={() => {
										editingId = c.id;
										editText = c.body;
									}}
								>
									{t('common.edit', 'Edit')}
								</button>
							{/if}
							{#if mayDelete(c)}
								<ConfirmButton
									class="comment__action"
									disabled={busy}
									data-testid="comment-delete-btn"
									onconfirm={() => run(() => ondelete(c.id))}
								>
									{t('common.delete', 'Delete')}
								</ConfirmButton>
							{/if}
						</div>
					{/if}
				{/if}
			</li>
		{/each}
	</ol>

	{#if error}
		<p class="form-error" role="alert" data-testid="comment-thread-error">{error}</p>
	{/if}

	{#if canComment}
		{#if replying}
			<CommentComposer
				bind:value={replyText}
				placeholder={t('comments.reply_placeholder', 'Reply… (@ to mention someone)')}
				submitLabel={t('comments.reply', 'Reply')}
				{busy}
				rows={2}
				autofocus
				testid="comment-reply"
				onsubmit={sendReply}
				oncancel={() => (replying = false)}
			/>
		{:else}
			<div class="thread__actions">
				{#if !thread.root.deleted}
					<button
						type="button"
						class="btn btn-secondary btn-sm"
						data-testid="comment-reply-btn"
						disabled={busy}
						onclick={() => (replying = true)}
					>
						<Icon name="reply" />
						{t('comments.reply', 'Reply')}
					</button>
				{/if}
				<button
					type="button"
					class="btn btn-secondary btn-sm"
					data-testid={thread.resolved ? 'comment-reopen-btn' : 'comment-resolve-btn'}
					disabled={busy}
					onclick={() => run(() => onresolve(thread.id, !thread.resolved))}
				>
					<Icon name={thread.resolved ? 'undo' : 'check'} />
					{thread.resolved ? t('comments.reopen', 'Reopen') : t('comments.resolve', 'Resolve')}
				</button>
			</div>
		{/if}
	{/if}
	{#if thread.resolved}
		<p class="thread__note" data-testid="comment-thread-resolved">
			<Icon name="check-circle" />
			{t(
				'comments.resolved_by',
				{
					name: personName(
						thread.resolved_by ? people.get(thread.resolved_by) : undefined,
						formerAccount
					),
					when: relativeTimeAgo(thread.resolved_at ?? null)
				},
				'Resolved by {{name}} {{when}}'
			)}
		</p>
	{/if}
</article>

<style>
	.thread {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		padding: 0.75rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
	}

	.thread--resolved {
		background: var(--color-bg-muted);
	}

	.thread__anchor {
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
	}

	.thread__where {
		font-size: var(--text-xs);
		color: var(--color-text-muted);
	}

	.thread__quote {
		margin: 0;
		padding: 0.2rem 0.5rem;
		border-left: 3px solid var(--color-accent);
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		white-space: pre-wrap;
		overflow-wrap: anywhere;
		max-height: 6rem;
		overflow: auto;
	}

	.thread__note {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		margin: 0;
		font-size: var(--text-xs);
		color: var(--color-text-muted);
	}

	.thread__comments {
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.comment__head {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.4rem;
	}

	.comment__author {
		font-weight: var(--weight-semibold, 600);
		font-size: var(--text-sm);
		color: var(--color-text-heading);
	}

	.comment__badge {
		font-size: var(--text-xs);
		padding: 0 0.35rem;
		border: 1px solid var(--color-badge-warning-border);
		border-radius: var(--radius-sm, 4px);
		color: var(--color-badge-warning-text);
	}

	.comment__time {
		font-size: var(--text-xs);
		color: var(--color-text-muted);
	}

	.comment__body {
		margin: 0.15rem 0 0;
		font-size: var(--text-sm);
		color: var(--color-text);
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.comment__body--deleted {
		font-style: italic;
		color: var(--color-text-muted);
	}

	.comment__mention {
		color: var(--color-accent-text);
		font-weight: var(--weight-semibold, 600);
	}

	.comment__actions {
		display: flex;
		gap: 0.75rem;
		margin-top: 0.15rem;
	}

	.comment__actions :global(.comment__action),
	.comment__action {
		padding: 0;
		border: none;
		background: none;
		color: var(--color-text-muted);
		font-size: var(--text-xs);
		cursor: pointer;
	}

	.comment__actions :global(.comment__action:hover),
	.comment__action:hover {
		color: var(--color-text);
		text-decoration: underline;
	}

	.thread__actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem;
	}
</style>
