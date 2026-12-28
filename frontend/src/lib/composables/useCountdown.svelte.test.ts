import { it, expect, vi, afterEach } from 'vitest';
import { flushSync } from 'svelte';
import { useCountdown } from './useCountdown.svelte';

afterEach(() => vi.useRealTimers());

// The clock kept the time at which the PAGE was made until its first tick.
// The consent page of an AI app waits for the server to read what the app
// publishes, so ten minutes began as "10:04" and then jumped to "9:59".
it('starts from the time left, however long the page waited before', () => {
	vi.useFakeTimers();
	const stop = $effect.root(() => {
		const clock = useCountdown();
		expect(clock.remaining).toBeNull();
		vi.advanceTimersByTime(4000);
		clock.start(600);
		flushSync();
		expect(clock.label).toBe('10:00');
		vi.advanceTimersByTime(1000);
		expect(clock.label).toBe('9:59');

		clock.start(0);
		expect(clock.expired).toBe(true);
	});
	stop();
});
