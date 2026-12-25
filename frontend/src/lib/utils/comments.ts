/**
 * Pure helpers for the comments panel: names, `@mention` editing and
 * rendering, and the counts the viewer's button shows. Kept out of the
 * component so the branches are pinned by unit tests.
 * Design: `docs/architecture/comments-and-suggestions.md`.
 */
import type { CommentPersonDto } from '$lib/api/generated/openapi/types.gen';

/** How a person is named in a discussion: their name, else their username. */
export function personName(person: CommentPersonDto | undefined, formerAccount: string): string {
	if (!person) return formerAccount;
	const full = [person.given_name, person.family_name]
		.filter((p): p is string => !!p && p.trim() !== '')
		.join(' ');
	return full || person.username;
}

/** Index people by id; later lists (a write's answer) win over earlier ones. */
export function peopleById(...lists: CommentPersonDto[][]): Map<string, CommentPersonDto> {
	const map = new Map<string, CommentPersonDto>();
	for (const list of lists) for (const p of list) map.set(p.id, p);
	return map;
}

// Same characters the server accepts in a mention (`parse_mentions` in
// `comment_service.rs`): ASCII letters, digits and `._-`, after an `@` that
// does not follow one of them or another `@` (so an e-mail address is not a
// mention). A trailing `.` or `-` is punctuation, not part of the name.
const MENTION_CHAR = /[A-Za-z0-9._-]/;

/**
 * The `@word` being typed at `caret`, if any: where its `@` is and what
 * follows it so far. `null` when the caret is not inside a mention.
 */
export function mentionQueryAt(
	text: string,
	caret: number
): { start: number; query: string } | null {
	let i = caret;
	while (i > 0 && MENTION_CHAR.test(text[i - 1])) i--;
	if (i === 0 || text[i - 1] !== '@') return null;
	const at = i - 1;
	if (at > 0 && (MENTION_CHAR.test(text[at - 1]) || text[at - 1] === '@')) return null;
	const query = text.slice(i, caret);
	if (query.length > 64) return null;
	return { start: at, query };
}

/** Replace the `@word` from `start` to `caret` with `@username ` . */
export function insertMention(
	text: string,
	start: number,
	caret: number,
	username: string
): { text: string; caret: number } {
	const inserted = `@${username} `;
	const next = text.slice(0, start) + inserted + text.slice(caret).replace(/^ /, '');
	return { text: next, caret: start + inserted.length };
}

export type BodySegment =
	| { kind: 'text'; text: string }
	| { kind: 'mention'; text: string; id: string };

/**
 * Split a comment's body into plain text and the mentions the server
 * confirmed (the ids in `mentions`), so only a name that reached someone is
 * highlighted. An `@name` that did not reach anyone stays plain text.
 */
export function bodySegments(
	body: string,
	mentions: string[],
	people: Map<string, CommentPersonDto>
): BodySegment[] {
	const byName = new Map<string, string>();
	for (const id of mentions) {
		const p = people.get(id);
		if (p) byName.set(p.username.toLowerCase(), id);
	}
	if (byName.size === 0) return body ? [{ kind: 'text', text: body }] : [];
	const out: BodySegment[] = [];
	const re = /(^|[^A-Za-z0-9._@-])@([A-Za-z0-9._-]+)/g;
	let last = 0;
	for (const m of body.matchAll(re)) {
		const name = m[2].replace(/[.-]+$/, '');
		const id = byName.get(name.toLowerCase());
		if (!id) continue;
		const at = (m.index ?? 0) + m[1].length;
		if (at > last) out.push({ kind: 'text', text: body.slice(last, at) });
		out.push({ kind: 'mention', text: `@${name}`, id });
		last = at + 1 + name.length;
	}
	if (last < body.length) out.push({ kind: 'text', text: body.slice(last) });
	return out;
}

/** The text a person has selected, trimmed to what an anchor may hold. */
export function quoteFromSelection(selected: string | null | undefined, max = 1000): string {
	const s = (selected ?? '').replace(/\s+/g, ' ').trim();
	if (s.length <= max) return s;
	return `${s.slice(0, max - 1)}…`;
}

// ── Suggested edits ─────────────────────────────────────────────────────

/** The file's line ending: CRLF only when every line break is one. */
export function lineEnding(text: string): '\r\n' | '\n' {
	const crlf = (text.match(/\r\n/g) ?? []).length;
	if (crlf === 0) return '\n';
	const lf = (text.match(/\n/g) ?? []).length;
	return crlf === lf ? '\r\n' : '\n';
}

/**
 * A textarea's text with the file's line endings put back.
 *
 * A `<textarea>` hands back every line break as `\n` whatever it was given
 * (the HTML spec normalises its value), so a suggestion edited from a
 * Windows-style file would otherwise propose changing every line.
 */
export function withLineEnding(text: string, eol: '\r\n' | '\n'): string {
	const lf = text.replace(/\r\n/g, '\n');
	return eol === '\n' ? lf : lf.replace(/\n/g, '\r\n');
}

/** Size of `text` in UTF-8 bytes, which is what the server's cap counts. */
export function utf8Size(text: string): number {
	return new TextEncoder().encode(text).length;
}

/**
 * Whether a download's ETag names the content `contentHash` identifies.
 * The file ETag is `"{first 16 hex of the content hash}-{mtime}"`
 * (`File::compute_etag`), so its prefix tells whether the bytes fetched are
 * the ones a suggestion will say it was written against. No ETag (an older
 * server, a proxy that strips it) is taken as a match: the server still
 * refuses a base it does not know.
 */
export function etagMatchesHash(etag: string | null, contentHash: string): boolean {
	if (!etag) return true;
	const bare = etag.replace(/^W\//, '').replace(/"/g, '');
	return bare.slice(0, 16) === contentHash.slice(0, 16);
}

/** Where a reviewer starts when updating a suggestion. */
export function reviseStart(detail: {
	proposed_text: string;
	rebase_text?: string | null;
	content_hash: string;
	suggestion: { base_content_hash: string };
}): { text: string; baseHash: string } {
	if (detail.rebase_text !== null && detail.rebase_text !== undefined) {
		return { text: detail.rebase_text, baseHash: detail.content_hash };
	}
	return { text: detail.proposed_text, baseHash: detail.suggestion.base_content_hash };
}
