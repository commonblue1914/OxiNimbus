<script lang="ts">
	/**
	 * The discussion beside a file: comment threads, and suggested edits for
	 * text and Markdown files.
	 *
	 * One panel for every place a file is opened (the viewer, and the
	 * `/discussion/{id}` page a notification links to), so threads, replies
	 * and suggestions behave the same wherever someone reads them. It loads
	 * everything itself from the file id and asks the server what the caller
	 * may do; the server refuses anything else.
	 *
	 * While open it asks again every 20 seconds (and when the tab comes back
	 * into view), so a reply written elsewhere shows up without a reload.
	 * Live updates over the message bus are a later step; see
	 * `docs/architecture/comments-and-suggestions.md`.
	 */
	import { onMount } from 'svelte';
	import {
		acceptFailure,
		createComment,
		createSuggestion,
		decideSuggestion,
		deleteComment,
		fetchSuggestionBase,
		getSuggestion,
		listComments,
		listSuggestions,
		setThreadResolved,
		updateComment,
		updateSuggestion,
		type CommentPersonDto,
		type FileCommentsDto,
		type FileSuggestionsDto,
		type SuggestionDetailDto
	} from '$lib/api/endpoints/comments';
	import CommentComposer from '$lib/components/comments/CommentComposer.svelte';
	import CommentThread from '$lib/components/comments/CommentThread.svelte';
	import SuggestionDetail from '$lib/components/comments/SuggestionDetail.svelte';
	import SuggestionEditor from '$lib/components/comments/SuggestionEditor.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { peopleById, personName, quoteFromSelection, reviseStart } from '$lib/utils/comments';
	import { errorMessage } from '$lib/utils/errors';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { relativeTimeAgo } from '$lib/utils/time';
	import { t } from '$lib/i18n/index.svelte';

	type Tab = 'comments' | 'suggestions';
	type SuggestionView =
		| { kind: 'list' }
		| { kind: 'detail'; id: string }
		| { kind: 'new'; text: string; baseHash: string }
		| {
				kind: 'revise';
				id: string;
				text: string;
				baseHash: string;
				summary: string;
				notice: string | null;
		  };

	interface Props {
		fileId: string;
		onclose: () => void;
		/** An accepted suggestion changed the file: reload what shows it. */
		onfilechanged?: () => void;
		initialTab?: Tab;
		/** Open this suggestion first (a notification's link). */
		initialSuggestionId?: string | null;
		/** Scroll this thread into view once loaded. */
		focusThreadId?: string | null;
	}

	let {
		fileId,
		onclose,
		onfilechanged,
		initialTab = 'comments',
		initialSuggestionId = null,
		focusThreadId = null
	}: Props = $props();

	const POLL_MS = 20_000;

	// svelte-ignore state_referenced_locally
	let tab = $state<Tab>(initialSuggestionId ? 'suggestions' : initialTab);
	let comments = $state<FileCommentsDto | null>(null);
	let commentsError = $state<string | null>(null);
	let extraPeople = $state<CommentPersonDto[]>([]);
	let showResolved = $state(false);

	let draft = $state('');
	let quote = $state('');
	let quoteHint = $state(false);
	let posting = $state(false);
	let postError = $state<string | null>(null);
	let unreachable = $state<string[]>([]);

	let suggestions = $state<FileSuggestionsDto | null>(null);
	let suggestionsError = $state<string | null>(null);
	// svelte-ignore state_referenced_locally
	let view = $state<SuggestionView>(
		initialSuggestionId ? { kind: 'detail', id: initialSuggestionId } : { kind: 'list' }
	);
	let detail = $state<SuggestionDetailDto | null>(null);
	let suggBusy = $state(false);
	let suggError = $state<string | null>(null);

	const commentsReq = latestRequest();
	const suggestionsReq = latestRequest();
	const detailReq = latestRequest();
	let focused = false;

	const meId = $derived(session.user?.id ?? null);
	const people = $derived(
		peopleById(comments?.people ?? [], suggestions?.people ?? [], detail?.people ?? [], extraPeople)
	);
	const openThreads = $derived((comments?.threads ?? []).filter((th) => !th.resolved));
	const resolvedThreads = $derived((comments?.threads ?? []).filter((th) => th.resolved));
	const showSuggestionsTab = $derived(
		!!comments && (comments.suggestions_supported || comments.open_suggestions > 0)
	);
	const formerAccount = $derived(t('comments.former_account', 'Former account'));

	async function loadComments() {
		const ctl = commentsReq.next();
		try {
			const res = await listComments(fileId);
			if (!commentsReq.isCurrent(ctl)) return;
			comments = res;
			commentsError = null;
			if (focusThreadId && !focused) {
				focused = true;
				if (res.threads.some((th) => th.id === focusThreadId && th.resolved)) showResolved = true;
				queueMicrotask(() =>
					document
						.querySelector(`[data-thread-id="${CSS.escape(focusThreadId ?? '')}"]`)
						?.scrollIntoView({ block: 'center' })
				);
			}
		} catch (e) {
			if (commentsReq.isCurrent(ctl)) commentsError = errorMessage(e);
		}
	}

	async function loadSuggestions() {
		const ctl = suggestionsReq.next();
		try {
			const res = await listSuggestions(fileId);
			if (!suggestionsReq.isCurrent(ctl)) return;
			suggestions = res;
			suggestionsError = null;
		} catch (e) {
			if (suggestionsReq.isCurrent(ctl)) suggestionsError = errorMessage(e);
		}
	}

	async function loadDetail(id: string) {
		const ctl = detailReq.next();
		try {
			const res = await getSuggestion(fileId, id);
			if (!detailReq.isCurrent(ctl)) return;
			detail = res;
		} catch (e) {
			if (detailReq.isCurrent(ctl)) suggError = errorMessage(e);
		}
	}

	function refresh() {
		if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return;
		void loadComments();
		if (tab !== 'suggestions') return;
		if (view.kind === 'list') void loadSuggestions();
		else if (view.kind === 'detail' && !suggBusy) void loadDetail(view.id);
	}

	onMount(() => {
		void loadComments();
		if (tab === 'suggestions') void loadSuggestions();
		if (view.kind === 'detail') void loadDetail(view.id);
		const timer = setInterval(refresh, POLL_MS);
		const onVisible = () => document.visibilityState === 'visible' && refresh();
		document.addEventListener('visibilitychange', onVisible);
		return () => {
			clearInterval(timer);
			document.removeEventListener('visibilitychange', onVisible);
			commentsReq.cancel();
			suggestionsReq.cancel();
			detailReq.cancel();
		};
	});

	function selectTab(next: Tab) {
		tab = next;
		if (next === 'suggestions' && !suggestions) void loadSuggestions();
	}

	function remember(found: CommentPersonDto[], missed: string[]) {
		extraPeople = [...extraPeople, ...found];
		unreachable = missed;
	}

	// ── Comments ──────────────────────────────────────────────────────────

	function takeQuote() {
		const picked = quoteFromSelection(
			typeof window === 'undefined' ? '' : window.getSelection()?.toString()
		);
		quote = picked;
		quoteHint = picked === '';
	}

	async function postThread(text: string) {
		posting = true;
		postError = null;
		try {
			const res = await createComment(fileId, text, quote ? { anchor: { quote } } : {});
			remember(res.people, res.unreachable_mentions);
			draft = '';
			quote = '';
			quoteHint = false;
			await loadComments();
		} catch (e) {
			postError = errorMessage(e);
		} finally {
			posting = false;
		}
	}

	async function reply(threadId: string, text: string) {
		const res = await createComment(fileId, text, { threadId });
		remember(res.people, res.unreachable_mentions);
		await loadComments();
	}

	async function edit(commentId: string, text: string) {
		const res = await updateComment(fileId, commentId, text);
		remember(res.people, res.unreachable_mentions);
		await loadComments();
	}

	async function remove(commentId: string) {
		await deleteComment(fileId, commentId);
		await loadComments();
	}

	async function resolve(threadId: string, resolved: boolean) {
		await setThreadResolved(fileId, threadId, resolved);
		await loadComments();
	}

	// ── Suggestions ───────────────────────────────────────────────────────

	async function runSugg(task: () => Promise<void>) {
		suggBusy = true;
		suggError = null;
		try {
			await task();
		} catch (e) {
			suggError = errorMessage(e);
		} finally {
			suggBusy = false;
		}
	}

	function openSuggestion(id: string) {
		view = { kind: 'detail', id };
		detail = null;
		suggError = null;
		void loadDetail(id);
	}

	function backToList() {
		view = { kind: 'list' };
		detail = null;
		suggError = null;
		void loadSuggestions();
	}

	/** The file's text and the hash it matches, listing again if it moved. */
	async function currentText(): Promise<{ text: string; hash: string }> {
		for (let attempt = 0; attempt < 2; attempt++) {
			if (!suggestions || attempt > 0) await loadSuggestions();
			const hash = suggestions?.content_hash;
			if (!hash) break;
			const text = await fetchSuggestionBase(fileId, hash);
			if (text !== null) return { text, hash };
		}
		throw new Error(
			t('suggestions.file_moving', 'The file is changing right now. Try again in a moment.')
		);
	}

	function startNew() {
		void runSugg(async () => {
			const { text, hash } = await currentText();
			view = { kind: 'new', text, baseHash: hash };
		});
	}

	function startRevise() {
		if (!detail) return;
		const start = reviseStart(detail);
		const notice =
			detail.merge === 'conflict'
				? t(
						'suggestions.revise_conflict',
						'The file changed on the same lines. The text below holds both versions there, between “<<<<<<< file now” and “>>>>>>> suggestion” lines: keep what should stay and delete the marker lines.'
					)
				: detail.merge === 'base_gone'
					? t(
							'suggestions.revise_base_gone',
							'The version this was written on is no longer kept. Check the text against the file as it is now before updating.'
						)
					: detail.merge === 'clean'
						? t(
								'suggestions.revise_clean',
								'The file changed since. The text below already includes those changes.'
							)
						: null;
		view = {
			kind: 'revise',
			id: detail.suggestion.id,
			text: start.text,
			baseHash: start.baseHash,
			summary: detail.suggestion.summary,
			notice
		};
		suggError = null;
	}

	function cancelEditor() {
		if (view.kind === 'revise') openSuggestion(view.id);
		else backToList();
	}

	function submitDraft(d: { proposedText: string; summary: string; baseHash: string }) {
		const current = view;
		void runSugg(async () => {
			const body = {
				baseContentHash: d.baseHash,
				proposedText: d.proposedText,
				summary: d.summary
			};
			const res =
				current.kind === 'revise'
					? await updateSuggestion(fileId, current.id, body)
					: await createSuggestion(fileId, body);
			remember(res.people, []);
			detail = res;
			view = { kind: 'detail', id: res.suggestion.id };
			void loadSuggestions();
			void loadComments();
		});
	}

	function decide(decision: 'accept' | 'reject' | 'withdraw', note = '') {
		if (!detail) return;
		const id = detail.suggestion.id;
		suggBusy = true;
		suggError = null;
		void (async () => {
			try {
				detail = await decideSuggestion(fileId, id, decision, note);
				void loadComments();
				if (decision === 'accept') onfilechanged?.();
			} catch (e) {
				const why = decision === 'accept' ? acceptFailure(e) : null;
				suggError =
					why === 'conflict'
						? t(
								'suggestions.accept_conflict',
								'The file changed on the same lines meanwhile, so this cannot be accepted as it is. The author needs to update it.'
							)
						: why === 'stale'
							? t(
									'suggestions.accept_stale',
									'Someone saved the file while this was being accepted. Accept again: it merges with their change.'
								)
							: why === 'busy'
								? t(
										'suggestions.accept_busy',
										'This suggestion is already settled, or someone else is accepting it.'
									)
								: errorMessage(e);
				await loadDetail(id);
			} finally {
				suggBusy = false;
			}
		})();
	}
</script>

<aside class="cpanel" data-testid="comments-panel" aria-label={t('comments.title', 'Discussion')}>
	<header class="cpanel__head">
		<h2 class="cpanel__title">{t('comments.title', 'Discussion')}</h2>
		<button
			type="button"
			class="cpanel__close"
			data-testid="comments-panel-close-btn"
			aria-label={t('comments.close', 'Close the discussion')}
			title={t('comments.close', 'Close the discussion')}
			onclick={onclose}
		>
			<Icon name="times" />
		</button>
	</header>

	{#if showSuggestionsTab}
		<div class="cpanel__tabs" role="tablist">
			<button
				type="button"
				role="tab"
				class="cpanel__tab"
				class:cpanel__tab--active={tab === 'comments'}
				aria-selected={tab === 'comments'}
				data-testid="comments-tab"
				onclick={() => selectTab('comments')}
			>
				<Icon name="comment" />
				{t('comments.tab_comments', { count: openThreads.length }, 'Comments ({{count}})')}
			</button>
			<button
				type="button"
				role="tab"
				class="cpanel__tab"
				class:cpanel__tab--active={tab === 'suggestions'}
				aria-selected={tab === 'suggestions'}
				data-testid="suggestions-tab"
				onclick={() => selectTab('suggestions')}
			>
				<Icon name="code-pull-request" />
				{t(
					'comments.tab_suggestions',
					{ count: comments?.open_suggestions ?? 0 },
					'Suggested edits ({{count}})'
				)}
			</button>
		</div>
	{/if}

	<div class="cpanel__body">
		{#if tab === 'comments'}
			{#if commentsError && !comments}
				<p class="form-error" role="alert">{commentsError}</p>
			{:else if !comments}
				<p class="cpanel__muted">{t('common.loading', 'Loading…')}</p>
			{:else}
				{#if !comments.can_comment}
					<p class="cpanel__muted" data-testid="comments-read-only">
						{t('comments.read_only', 'You can read this discussion but not take part in it.')}
					</p>
				{/if}
				{#if comments.threads.length === 0}
					<p class="cpanel__muted" data-testid="comments-empty">
						{comments.can_comment
							? t('comments.empty', 'No comments yet. Start the discussion below.')
							: t('comments.empty_read_only', 'No comments yet.')}
					</p>
				{/if}
				{#each openThreads as thread (thread.id)}
					<CommentThread
						{thread}
						{people}
						{meId}
						canComment={comments.can_comment}
						canModerate={comments.can_moderate}
						onreply={reply}
						onedit={edit}
						ondelete={remove}
						onresolve={resolve}
					/>
				{/each}
				{#if resolvedThreads.length > 0}
					<button
						type="button"
						class="cpanel__toggle"
						data-testid="comments-show-resolved-btn"
						aria-expanded={showResolved}
						onclick={() => (showResolved = !showResolved)}
					>
						<Icon name={showResolved ? 'chevron-down' : 'chevron-right'} />
						{t(
							'comments.resolved_count',
							{ count: resolvedThreads.length },
							'Resolved threads ({{count}})'
						)}
					</button>
					{#if showResolved}
						{#each resolvedThreads as thread (thread.id)}
							<CommentThread
								{thread}
								{people}
								{meId}
								canComment={comments.can_comment}
								canModerate={comments.can_moderate}
								onreply={reply}
								onedit={edit}
								ondelete={remove}
								onresolve={resolve}
							/>
						{/each}
					{/if}
				{/if}
			{/if}
		{:else if view.kind === 'list'}
			{#if suggestionsError && !suggestions}
				<p class="form-error" role="alert">{suggestionsError}</p>
			{:else if !suggestions}
				<p class="cpanel__muted">{t('common.loading', 'Loading…')}</p>
			{:else}
				<p class="cpanel__muted">
					{suggestions.can_review
						? t(
								'suggestions.intro_reviewer',
								'People who can comment may propose changes to this file. You can accept or reject them.'
							)
						: t(
								'suggestions.intro',
								'Propose a change to this file. Someone who can edit it accepts or rejects it.'
							)}
				</p>
				{#if suggestionsError}
					<p class="form-error" role="alert">{suggestionsError}</p>
				{/if}
				{#if suggError}
					<p class="form-error" role="alert" data-testid="suggestion-error">{suggError}</p>
				{/if}
				{#if suggestions.can_suggest && suggestions.supported}
					<button
						type="button"
						class="btn btn-primary btn-sm cpanel__new"
						data-testid="suggestion-new-btn"
						disabled={suggBusy}
						onclick={startNew}
					>
						<Icon name="pen" />
						{t('suggestions.new', 'Suggest an edit')}
					</button>
				{/if}
				{#if suggestions.suggestions.length === 0}
					<p class="cpanel__muted" data-testid="suggestions-empty">
						{t('suggestions.empty', 'No suggested edits yet.')}
					</p>
				{:else}
					<ul class="cpanel__list">
						{#each suggestions.suggestions as s (s.id)}
							<li>
								<button
									type="button"
									class="cpanel__item"
									data-testid="suggestion-row"
									data-suggestion-id={s.id}
									onclick={() => openSuggestion(s.id)}
								>
									<span class="cpanel__item-head">
										<span class="cpanel__item-author">
											{personName(people.get(s.author_id), formerAccount)}
										</span>
										<span class="cpanel__badge cpanel__badge--{s.status}">
											{s.status === 'open'
												? s.behind
													? t('suggestions.status_behind', 'Open, file changed since')
													: t('suggestions.status_open', 'Open')
												: s.status === 'accepted'
													? t('suggestions.status_accepted', 'Accepted')
													: s.status === 'rejected'
														? t('suggestions.status_rejected', 'Rejected')
														: t('suggestions.status_withdrawn', 'Withdrawn')}
										</span>
										<span class="cpanel__muted-sm">{relativeTimeAgo(s.created_at)}</span>
									</span>
									<span class="cpanel__item-summary">
										{s.summary || t('suggestions.no_summary', 'No note')}
									</span>
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			{/if}
		{:else if view.kind === 'detail'}
			{#if detail}
				<SuggestionDetail
					{detail}
					{people}
					{meId}
					canReview={suggestions?.can_review ?? comments?.can_review ?? false}
					canSuggest={suggestions?.can_suggest ?? comments?.can_comment ?? false}
					busy={suggBusy}
					error={suggError}
					onaccept={(note) => decide('accept', note)}
					onreject={(note) => decide('reject', note)}
					onwithdraw={() => decide('withdraw')}
					onrevise={startRevise}
					onback={backToList}
				/>
			{:else if suggError}
				<p class="form-error" role="alert">{suggError}</p>
				<button type="button" class="btn btn-secondary btn-sm" onclick={backToList}>
					{t('suggestions.all', 'All suggestions')}
				</button>
			{:else}
				<p class="cpanel__muted">{t('common.loading', 'Loading…')}</p>
			{/if}
		{:else}
			{#key view}
				<SuggestionEditor
					initialText={view.text}
					baseHash={view.baseHash}
					initialSummary={view.kind === 'revise' ? view.summary : ''}
					notice={view.kind === 'revise' ? view.notice : null}
					requireChange={view.kind === 'new'}
					submitLabel={view.kind === 'revise'
						? t('suggestions.save_update', 'Update suggestion')
						: t('suggestions.propose', 'Propose')}
					busy={suggBusy}
					error={suggError}
					onsubmit={submitDraft}
					oncancel={cancelEditor}
				/>
			{/key}
		{/if}
	</div>

	{#if tab === 'comments' && comments?.can_comment}
		<footer class="cpanel__compose">
			{#if quote}
				<div class="cpanel__quote">
					<blockquote>{quote}</blockquote>
					<button
						type="button"
						class="cpanel__close"
						aria-label={t('comments.remove_quote', 'Remove the quote')}
						onclick={() => (quote = '')}
					>
						<Icon name="times" />
					</button>
				</div>
			{/if}
			{#if unreachable.length > 0}
				<p class="cpanel__warn" role="status" data-testid="comments-unreachable">
					{t(
						'comments.unreachable',
						{ names: unreachable.map((n) => `@${n}`).join(', ') },
						'Not told: {{names}}. There is no such person, or they cannot see this file.'
					)}
				</p>
			{/if}
			{#if postError}
				<p class="form-error" role="alert" data-testid="comments-post-error">{postError}</p>
			{/if}
			<CommentComposer
				bind:value={draft}
				placeholder={t('comments.new_placeholder', 'Add a comment… (@ to mention someone)')}
				submitLabel={t('comments.post', 'Comment')}
				busy={posting}
				testid="comment-new"
				onsubmit={postThread}
			>
				{#snippet extra()}
					<button
						type="button"
						class="cpanel__quote-btn"
						data-testid="comment-quote-btn"
						title={t('comments.quote_hint', 'Select text in the file, then press this')}
						onmousedown={(e) => e.preventDefault()}
						onclick={takeQuote}
					>
						<Icon name="quote-left" />
						{t('comments.quote', 'Quote selection')}
					</button>
					{#if quoteHint}
						<span class="cpanel__muted-sm">
							{t('comments.quote_nothing', 'Select some text in the file first.')}
						</span>
					{/if}
				{/snippet}
			</CommentComposer>
		</footer>
	{/if}
</aside>

<style>
	.cpanel {
		display: flex;
		flex-direction: column;
		min-height: 0;
		height: 100%;
		background: var(--color-bg-surface);
		border-left: 1px solid var(--color-border);
	}

	.cpanel__head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		padding: 0.6rem 0.9rem;
		border-bottom: 1px solid var(--color-border);
	}

	.cpanel__title {
		margin: 0;
		font-size: var(--text-base, 1rem);
		color: var(--color-text-heading);
	}

	.cpanel__close {
		background: none;
		border: none;
		color: var(--color-text);
		cursor: pointer;
		padding: 0.25rem 0.4rem;
	}

	.cpanel__tabs {
		display: flex;
		border-bottom: 1px solid var(--color-border);
	}

	.cpanel__tab {
		flex: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 0.35rem;
		padding: 0.5rem;
		border: none;
		border-bottom: 2px solid transparent;
		background: none;
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		cursor: pointer;
	}

	.cpanel__tab--active {
		color: var(--color-accent-text);
		border-bottom-color: var(--color-accent);
	}

	.cpanel__body {
		flex: 1;
		min-height: 0;
		overflow: auto;
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
		padding: 0.75rem;
		background: var(--color-bg-muted);
	}

	.cpanel__muted {
		margin: 0;
		font-size: var(--text-sm);
		color: var(--color-text-muted);
	}

	.cpanel__muted-sm {
		font-size: var(--text-xs);
		color: var(--color-text-muted);
	}

	.cpanel__warn {
		margin: 0;
		padding: 0.4rem 0.55rem;
		border-radius: var(--radius-md);
		background: var(--color-warning-bg);
		color: var(--color-warning-text);
		font-size: var(--text-sm);
	}

	.cpanel__toggle {
		align-self: flex-start;
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		padding: 0;
		border: none;
		background: none;
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		cursor: pointer;
	}

	.cpanel__new {
		align-self: flex-start;
	}

	.cpanel__list {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.cpanel__item {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		width: 100%;
		padding: 0.6rem 0.7rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		color: var(--color-text);
		text-align: start;
		cursor: pointer;
	}

	.cpanel__item:hover {
		background: var(--color-bg-hover);
	}

	.cpanel__item-head {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.4rem;
	}

	.cpanel__item-author {
		font-weight: var(--weight-semibold, 600);
		font-size: var(--text-sm);
	}

	.cpanel__item-summary {
		font-size: var(--text-sm);
		color: var(--color-text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.cpanel__badge {
		font-size: var(--text-xs);
		padding: 0 0.4rem;
		border-radius: var(--radius-sm, 4px);
		background: var(--color-bg-muted);
		color: var(--color-text-muted);
	}

	.cpanel__badge--open {
		background: var(--color-info-bg);
		color: var(--color-info-text);
	}

	.cpanel__badge--accepted {
		background: var(--color-success-bg);
		color: var(--color-success-text);
	}

	.cpanel__badge--rejected {
		background: var(--color-error-bg);
		color: var(--color-error-text);
	}

	.cpanel__compose {
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
		padding: 0.6rem 0.75rem;
		border-top: 1px solid var(--color-border);
	}

	.cpanel__quote {
		display: flex;
		align-items: flex-start;
		gap: 0.3rem;
	}

	.cpanel__quote blockquote {
		flex: 1;
		margin: 0;
		padding: 0.2rem 0.5rem;
		border-left: 3px solid var(--color-accent);
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		max-height: 4.5rem;
		overflow: auto;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.cpanel__quote-btn {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		padding: 0;
		border: none;
		background: none;
		color: var(--color-text-muted);
		font-size: var(--text-xs);
		cursor: pointer;
		white-space: nowrap;
	}

	.cpanel__quote-btn:hover {
		color: var(--color-text);
	}
</style>
