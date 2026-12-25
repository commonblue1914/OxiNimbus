import { describe, it, expect } from 'vitest';
import type { CommentPersonDto } from '$lib/api/generated/openapi/types.gen';
import {
	bodySegments,
	etagMatchesHash,
	insertMention,
	lineEnding,
	mentionQueryAt,
	peopleById,
	personName,
	quoteFromSelection,
	reviseStart,
	utf8Size,
	withLineEnding
} from './comments';

const ana: CommentPersonDto = {
	id: 'a',
	username: 'ana',
	given_name: 'Ana',
	family_name: 'Lima',
	is_external: false
};
const bo: CommentPersonDto = {
	id: 'b',
	username: 'bo.k',
	given_name: null,
	family_name: null,
	is_external: true
};

describe('personName', () => {
	it('prefers the name, then the username', () => {
		expect(personName(ana, 'x')).toBe('Ana Lima');
		expect(personName(bo, 'x')).toBe('bo.k');
	});

	// Pin: a person missing from `people` is a former account (the server
	// keeps their comments after the account goes). Showing an id or
	// "undefined" there leaked through an earlier draft of the panel.
	it('names a missing person as a former account', () => {
		expect(personName(undefined, 'Former account')).toBe('Former account');
	});
});

describe('mentionQueryAt', () => {
	it('finds the word being typed after @', () => {
		expect(mentionQueryAt('hi @an', 6)).toEqual({ start: 3, query: 'an' });
		expect(mentionQueryAt('@', 1)).toEqual({ start: 0, query: '' });
	});

	// Pin: an e-mail address is not a mention, the same rule as the server's
	// parser. Offering suggestions inside "ana@example.org" would rewrite it.
	it('ignores an @ inside a word', () => {
		expect(mentionQueryAt('ana@exa', 7)).toBeNull();
	});

	it('is null away from a mention', () => {
		expect(mentionQueryAt('hello there', 5)).toBeNull();
		expect(mentionQueryAt('@ana done', 9)).toBeNull();
	});
});

describe('insertMention', () => {
	it('replaces the partial name and puts the caret after it', () => {
		expect(insertMention('hi @an', 3, 6, 'ana')).toEqual({ text: 'hi @ana ', caret: 8 });
		expect(insertMention('hi @an rest', 3, 6, 'ana')).toEqual({ text: 'hi @ana rest', caret: 8 });
	});
});

describe('bodySegments', () => {
	const people = peopleById([ana, bo]);

	it('highlights only confirmed mentions', () => {
		expect(bodySegments('ask @ana and @zed', ['a'], people)).toEqual([
			{ kind: 'text', text: 'ask ' },
			{ kind: 'mention', text: '@ana', id: 'a' },
			{ kind: 'text', text: ' and @zed' }
		]);
	});

	// Pin: a sentence-ending full stop belongs to the sentence, as on the
	// server ("thanks @bo.k." mentions bo.k).
	it('drops trailing punctuation from the name', () => {
		expect(bodySegments('thanks @bo.k.', ['b'], people)).toEqual([
			{ kind: 'text', text: 'thanks ' },
			{ kind: 'mention', text: '@bo.k', id: 'b' },
			{ kind: 'text', text: '.' }
		]);
	});

	it('matches names case-insensitively and leaves e-mail alone', () => {
		expect(bodySegments('@ANA mail ana@x.org', ['a'], people)).toEqual([
			{ kind: 'mention', text: '@ANA', id: 'a' },
			{ kind: 'text', text: ' mail ana@x.org' }
		]);
	});

	it('returns the plain body when nobody was mentioned', () => {
		expect(bodySegments('plain', [], people)).toEqual([{ kind: 'text', text: 'plain' }]);
		expect(bodySegments('', [], people)).toEqual([]);
	});
});

describe('quoteFromSelection', () => {
	it('collapses whitespace and caps the length', () => {
		expect(quoteFromSelection('  a\n\n b ')).toBe('a b');
		expect(quoteFromSelection('x'.repeat(1005), 1000)).toHaveLength(1000);
		expect(quoteFromSelection(null)).toBe('');
	});
});

describe('line endings', () => {
	it('keeps CRLF only for an all-CRLF file', () => {
		expect(lineEnding('a\r\nb\r\n')).toBe('\r\n');
		expect(lineEnding('a\r\nb\n')).toBe('\n');
		expect(lineEnding('one line')).toBe('\n');
	});

	// Pin: a textarea returns `\n` for every line break. Without putting
	// CRLF back, a suggestion on a Windows-style file proposed rewriting
	// every line and buried the real change.
	it('puts CRLF back after a textarea edit', () => {
		expect(withLineEnding('a\nb\n', '\r\n')).toBe('a\r\nb\r\n');
		expect(withLineEnding('a\r\nb', '\n')).toBe('a\nb');
	});
});

describe('utf8Size', () => {
	it('counts bytes, not characters', () => {
		expect(utf8Size('é')).toBe(2);
		expect(utf8Size('abc')).toBe(3);
	});
});

describe('etagMatchesHash', () => {
	const hash = '0123456789abcdef' + 'f'.repeat(48);

	it('compares the 16-character prefix', () => {
		expect(etagMatchesHash('"0123456789abcdef-1700000000"', hash)).toBe(true);
		expect(etagMatchesHash('W/"0123456789abcdef-1700000000"', hash)).toBe(true);
		expect(etagMatchesHash('"ffffffffffffffff-1700000000"', hash)).toBe(false);
	});

	it('takes a missing ETag as a match', () => {
		expect(etagMatchesHash(null, hash)).toBe(true);
	});
});

describe('reviseStart', () => {
	const base = {
		proposed_text: 'mine',
		content_hash: 'now',
		suggestion: { base_content_hash: 'then' }
	};

	// Pin: a suggestion that fell behind is updated from the server's merge
	// (with conflict markers) against the file NOW. Starting from the old
	// text with the new hash would silently drop the other person's change.
	it('starts a behind suggestion from the merge, based on the file now', () => {
		expect(reviseStart({ ...base, rebase_text: 'merged' })).toEqual({
			text: 'merged',
			baseHash: 'now'
		});
	});

	it('keeps an up-to-date suggestion on its own base', () => {
		expect(reviseStart({ ...base, rebase_text: null })).toEqual({ text: 'mine', baseHash: 'then' });
	});
});
