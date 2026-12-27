import { describe, it, expect, vi, beforeEach } from 'vitest';

const { ui } = vi.hoisted(() => ({ ui: { notify: vi.fn() } }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));

import { copyText } from './clipboard';

function clipboard(writeText: (text: string) => Promise<void>) {
	Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
}

beforeEach(() => {
	vi.clearAllMocks();
});

describe('copyText', () => {
	// What is copied is an address, a key or a one-time code that someone
	// pastes elsewhere: a helper that trimmed or re-encoded it would hand
	// over something that no longer works, with a toast that says it did.
	it('copies the text unchanged and says so', async () => {
		const writeText = vi.fn(async () => {});
		clipboard(writeText);
		await expect(copyText(' files.meridian.example ')).resolves.toBe(true);
		expect(writeText).toHaveBeenCalledWith(' files.meridian.example ');
		expect(ui.notify).toHaveBeenCalledExactlyOnceWith('Copied to clipboard', 'success');
	});

	// A browser may refuse the clipboard (no permission, an insecure page).
	// Without the catch the click would do nothing and say nothing, and a
	// "copied" toast after a failure would be worse: the person would paste
	// whatever was there before.
	it('says the copy failed instead of claiming it worked', async () => {
		clipboard(vi.fn(async () => Promise.reject(new Error('denied'))));
		await expect(copyText('Y29kZS1mb3ItYm8')).resolves.toBe(false);
		expect(ui.notify).toHaveBeenCalledExactlyOnceWith('Copy failed', 'error');
	});
});
