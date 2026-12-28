import { describe, it, expect } from 'vitest';
import { CHECK_WORDS, checkWordsMatch, pickCheckPositions } from './recoveryCheck';

const PHRASE = 'alpha bravo charlie delta echo foxtrot golf hotel';

describe('which words are asked for', () => {
	it('are different positions, in order, inside the phrase', () => {
		for (let run = 0; run < 200; run++) {
			const picked = pickCheckPositions(24);
			expect(picked).toHaveLength(CHECK_WORDS);
			expect(new Set(picked).size).toBe(CHECK_WORDS);
			expect([...picked].sort((a, b) => a - b)).toEqual(picked);
			expect(picked.every((p) => p >= 0 && p < 24)).toBe(true);
		}
	});

	// A source that repeats itself must not end in the same word asked twice.
	it('draws again on a repeat', () => {
		const draws = [5, 5, 5, 2, 7];
		expect(pickCheckPositions(8, () => draws.shift() ?? 0)).toEqual([2, 5, 7]);
	});
});

describe('checking the typed words', () => {
	it('passes the right words, whatever their case and outer spaces', () => {
		expect(checkWordsMatch(PHRASE, [0, 3, 7], [' Alpha', 'DELTA ', 'hotel'])).toBe(true);
	});

	// The check exists to catch a sheet that is wrong. A word from the
	// phrase at another position is a wrong sheet.
	it('refuses a word of the phrase at the wrong position', () => {
		expect(checkWordsMatch(PHRASE, [0, 3, 7], ['alpha', 'echo', 'hotel'])).toBe(false);
	});

	it('refuses missing words', () => {
		expect(checkWordsMatch(PHRASE, [0, 3, 7], ['alpha', 'delta'])).toBe(false);
		expect(checkWordsMatch(PHRASE, [0, 3, 7], ['alpha', 'delta', ''])).toBe(false);
	});
});
