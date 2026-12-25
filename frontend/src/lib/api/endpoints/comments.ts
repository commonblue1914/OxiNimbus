/**
 * Comments and suggested edits on files.
 *
 * Threads, replies, mentions, resolving and moderation on any file a person
 * can read; suggested edits to text and Markdown files that someone who may
 * change the file accepts or rejects. The server decides every permission
 * and says what the caller may do (`can_comment`, `can_review`, …); these
 * wrappers only carry the calls. Design:
 * `docs/architecture/comments-and-suggestions.md`.
 */
import { ApiError, apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import { fileInlineUrl } from '$lib/api/endpoints/files';
import { etagMatchesHash } from '$lib/utils/comments';
import type {
	CommentAnchorDto,
	CommentDto,
	CommentPersonDto,
	CommentSettingsDto,
	CommentThreadDto,
	CommentWriteResultDto,
	CommentsStatusDto,
	DiffHunkDto,
	FileCommentsDto,
	FileSuggestionsDto,
	SuggestionDetailDto,
	SuggestionDto
} from '$lib/api/generated/openapi/types.gen';

export type {
	CommentAnchorDto,
	CommentDto,
	CommentPersonDto,
	CommentSettingsDto,
	CommentThreadDto,
	CommentWriteResultDto,
	DiffHunkDto,
	FileCommentsDto,
	FileSuggestionsDto,
	SuggestionDetailDto,
	SuggestionDto
};

function fileBase(fileId: string): string {
	return `/api/files/${encodeURIComponent(fileId)}`;
}

async function send<T>(url: string, method: string, body?: unknown): Promise<T> {
	const res = await apiFetch(url, {
		method,
		credentials: 'same-origin',
		headers:
			body === undefined
				? { ...getCsrfHeaders() }
				: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	if (res.status === 204) return undefined as T;
	return (await res.json()) as T;
}

/** Whether the caller's organization has comments on. Any member may ask. */
export async function fetchCommentsStatus(): Promise<boolean> {
	const body = await apiJson<CommentsStatusDto>('/api/comments/status', {
		credentials: 'same-origin'
	});
	return body.enabled === true;
}

// ── Comments ────────────────────────────────────────────────────────────

export function listComments(fileId: string): Promise<FileCommentsDto> {
	return apiJson<FileCommentsDto>(`${fileBase(fileId)}/comments`, {
		credentials: 'same-origin'
	});
}

/** Start a thread (with an optional anchor) or reply to one. */
export function createComment(
	fileId: string,
	body: string,
	opts: { threadId?: string; anchor?: CommentAnchorDto } = {}
): Promise<CommentWriteResultDto> {
	const payload: Record<string, unknown> = { body };
	if (opts.threadId) payload.thread_id = opts.threadId;
	if (opts.anchor) payload.anchor = opts.anchor;
	return send<CommentWriteResultDto>(`${fileBase(fileId)}/comments`, 'POST', payload);
}

export function updateComment(
	fileId: string,
	commentId: string,
	body: string
): Promise<CommentWriteResultDto> {
	return send<CommentWriteResultDto>(
		`${fileBase(fileId)}/comments/${encodeURIComponent(commentId)}`,
		'PATCH',
		{ body }
	);
}

export function deleteComment(fileId: string, commentId: string): Promise<void> {
	return send<void>(`${fileBase(fileId)}/comments/${encodeURIComponent(commentId)}`, 'DELETE');
}

/** Resolve (`true`) or reopen (`false`) the thread a comment belongs to. */
export function setThreadResolved(
	fileId: string,
	commentId: string,
	resolved: boolean
): Promise<void> {
	return send<void>(
		`${fileBase(fileId)}/comments/${encodeURIComponent(commentId)}/${resolved ? 'resolve' : 'reopen'}`,
		'POST'
	);
}

// ── Suggestions ─────────────────────────────────────────────────────────

export function listSuggestions(fileId: string): Promise<FileSuggestionsDto> {
	return apiJson<FileSuggestionsDto>(`${fileBase(fileId)}/suggestions`, {
		credentials: 'same-origin'
	});
}

export function getSuggestion(fileId: string, suggestionId: string): Promise<SuggestionDetailDto> {
	return apiJson<SuggestionDetailDto>(
		`${fileBase(fileId)}/suggestions/${encodeURIComponent(suggestionId)}`,
		{ credentials: 'same-origin' }
	);
}

/**
 * The file's text to start a suggestion from, checked against
 * `contentHash` (what the suggestion will say it was written against).
 *
 * Decoded strictly: a byte-order mark is kept (the server compares bytes,
 * and dropping it would propose deleting it) and invalid UTF-8 is an error
 * rather than replacement characters the suggestion would then "propose".
 * Returns `null` when the file changed between the listing and the read;
 * the caller lists again and retries.
 */
export async function fetchSuggestionBase(
	fileId: string,
	contentHash: string
): Promise<string | null> {
	const res = await apiFetch(fileInlineUrl(fileId), { credentials: 'same-origin' });
	if (!res.ok) throw await apiErrorFromResponse(res);
	if (!etagMatchesHash(res.headers.get('ETag'), contentHash)) return null;
	const bytes = await res.arrayBuffer();
	return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
}

/** A whole new text for the file, edited from `baseContentHash`. */
export interface SuggestionDraft {
	baseContentHash: string;
	proposedText: string;
	summary: string;
}

function draftBody(d: SuggestionDraft) {
	return {
		base_content_hash: d.baseContentHash,
		proposed_text: d.proposedText,
		summary: d.summary
	};
}

export function createSuggestion(
	fileId: string,
	draft: SuggestionDraft
): Promise<SuggestionDetailDto> {
	return send<SuggestionDetailDto>(`${fileBase(fileId)}/suggestions`, 'POST', draftBody(draft));
}

export function updateSuggestion(
	fileId: string,
	suggestionId: string,
	draft: SuggestionDraft
): Promise<SuggestionDetailDto> {
	return send<SuggestionDetailDto>(
		`${fileBase(fileId)}/suggestions/${encodeURIComponent(suggestionId)}`,
		'PUT',
		draftBody(draft)
	);
}

export type SuggestionDecision = 'accept' | 'reject' | 'withdraw';

export function decideSuggestion(
	fileId: string,
	suggestionId: string,
	decision: SuggestionDecision,
	note?: string
): Promise<SuggestionDetailDto> {
	const url = `${fileBase(fileId)}/suggestions/${encodeURIComponent(suggestionId)}/${decision}`;
	// Withdraw takes no body; accept and reject take an optional note.
	return decision === 'withdraw'
		? send<SuggestionDetailDto>(url, 'POST')
		: send<SuggestionDetailDto>(url, 'POST', note?.trim() ? { note: note.trim() } : {});
}

/**
 * Why an accept was refused, in the terms the panel explains:
 * - `conflict`: the file changed on the same lines (or its starting content
 *   is gone); only the author can update the suggestion.
 * - `stale`: someone saved while it was being applied; trying again merges
 *   with that save.
 * - `busy`: already settled, or another reviewer is applying it.
 * - `null`: anything else (shown as a plain error).
 */
export function acceptFailure(e: unknown): 'conflict' | 'stale' | 'busy' | null {
	if (!(e instanceof ApiError)) return null;
	if (e.errorType === 'SuggestionConflict') return 'conflict';
	if (e.status === 412) return 'stale';
	if (e.status === 409) return 'busy';
	return null;
}

// ── The organization's switch (administrators) ──────────────────────────

export function fetchCommentSettings(): Promise<CommentSettingsDto> {
	return apiJson<CommentSettingsDto>('/api/admin/tenant/comments', {
		credentials: 'same-origin'
	});
}

export function setCommentsEnabled(enabled: boolean): Promise<CommentSettingsDto> {
	return send<CommentSettingsDto>('/api/admin/tenant/comments', 'PUT', { enabled });
}
