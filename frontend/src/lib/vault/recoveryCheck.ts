/**
 * "Type back three of the words": the check that a recovery phrase was
 * really written down before the key set it opens is stored.
 *
 * Without it, the first time a person learns that their sheet is wrong or
 * missing is the day they need it, and then nobody can help them.
 */

/** How many words are asked for. */
export const CHECK_WORDS = 3;

/** `CHECK_WORDS` different positions (from 0) in a phrase of `total` words, in order. */
export function pickCheckPositions(
	total: number,
	random: (max: number) => number = randomBelow
): number[] {
	const picked = new Set<number>();
	while (picked.size < Math.min(CHECK_WORDS, total)) picked.add(random(total));
	return [...picked].sort((a, b) => a - b);
}

/** Whether each typed word is the phrase's word at its position. Case and outer spaces do not count. */
export function checkWordsMatch(phrase: string, positions: number[], typed: string[]): boolean {
	const words = phrase.split(' ');
	return positions.every((p, i) => (typed[i] ?? '').trim().toLowerCase() === words[p]);
}

function randomBelow(max: number): number {
	// Which words are asked for is no secret, but `Math.random` has no
	// place in a file next to key code.
	const limit = Math.floor(0x1_0000_0000 / max) * max;
	const one = new Uint32Array(1);
	do crypto.getRandomValues(one);
	while (one[0] >= limit);
	return one[0] % max;
}
