import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/svelte';

// The page, the store and the worker's logic are real. Only the server is
// played, by `server` below, and the worker is run in this thread.
vi.mock('$lib/api/endpoints/vault', () => ({
	fetchVaultStatus: vi.fn(),
	fetchVaultKeys: vi.fn(),
	createVaultKeys: vi.fn(),
	replaceVaultKeyWrap: vi.fn()
}));
const { session } = vi.hoisted(() => ({
	session: {
		loaded: true,
		load: vi.fn(),
		user: { id: '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11', username: 'alice' }
	}
}));
vi.mock('$lib/stores/session.svelte', () => ({ session }));

import { ApiError } from '$lib/api/client';
import {
	createVaultKeys,
	fetchVaultKeys,
	fetchVaultStatus,
	replaceVaultKeyWrap,
	type CreateVaultKeysDto,
	type VaultKeysDto
} from '$lib/api/endpoints/vault';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { IDLE_LOCK_MS, vault } from '$lib/stores/vault.svelte';
import { setVaultTransport } from '$lib/vault/vaultClient';
import { VaultSession } from '$lib/vault/vaultSession';
import VaultPage from './+page.svelte';

const PASSPHRASE = 'correct horse battery staple';
const NOW = '2026-12-28T10:00:00Z';

/** What the server keeps: the key set, and the verifier it would compare. */
const server: { enabled: boolean; keys: VaultKeysDto | null; verifier: string | null } = {
	enabled: true,
	keys: null,
	verifier: null
};

beforeEach(() => {
	cleanup();
	vi.resetAllMocks();
	vault.reset();
	server.enabled = true;
	server.keys = null;
	server.verifier = null;
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	serverConfig.features = { ...serverConfig.features, vaults: true };

	vi.mocked(fetchVaultStatus).mockImplementation(async () => ({
		enabled: server.enabled,
		has_keys: server.keys !== null
	}));
	vi.mocked(fetchVaultKeys).mockImplementation(async () => server.keys);
	vi.mocked(createVaultKeys).mockImplementation(async (sent: CreateVaultKeysDto) => {
		const { verifier, wraps, ...rest } = sent;
		server.verifier = verifier;
		server.keys = {
			...rest,
			created_at: NOW,
			updated_at: NOW,
			wraps: [
				{ method: 'passphrase', created_at: NOW, ...wraps.passphrase },
				{ method: 'recovery', created_at: NOW, ...wraps.recovery }
			]
		};
		return server.keys;
	});
	vi.mocked(replaceVaultKeyWrap).mockImplementation(async (method, change) => {
		if (!server.keys || change.verifier !== server.verifier) {
			throw new ApiError(403, '', '/api/vault/keys/wraps', 'Forbidden', 'no');
		}
		server.keys = {
			...server.keys,
			wraps: server.keys.wraps.map((w) =>
				w.method === method ? { method, created_at: NOW, ...change.wrap } : w
			)
		};
	});
});

const type = (id: string, value: string) =>
	fireEvent.input(screen.getByTestId(id), { target: { value } });
const press = (id: string) => fireEvent.click(screen.getByTestId(id));
const disabled = (id: string) => (screen.getByTestId(id) as HTMLButtonElement).disabled;
const LONG = { timeout: 20_000 };

function shownWords(): string[] {
	return [...screen.getByTestId('vault-words').querySelectorAll('li')].map(
		(li) => li.textContent?.trim() ?? ''
	);
}

/** Type back the words the page asks for. */
async function typeBack(words: string[]) {
	const asked = [...screen.getByTestId('vault-check').querySelectorAll('label > span')].map(
		(span) => Number(/\d+/.exec(span.textContent ?? '')?.[0])
	);
	expect(asked).toHaveLength(3);
	for (const [i, number] of asked.entries()) await type(`vault-check-word-${i}`, words[number - 1]);
}

/** From an account with no key set to an opened one. Returns the 24 words. */
async function setUp(): Promise<string[]> {
	render(VaultPage);
	await screen.findByTestId('vault-setup');
	await type('vault-new-passphrase', PASSPHRASE);
	await type('vault-repeat-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-setup'));
	await screen.findByTestId('vault-sheet', undefined, LONG);
	const words = shownWords();
	await press('vault-sheet-next');
	await typeBack(words);
	await fireEvent.submit(screen.getByTestId('vault-check'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);
	return words;
}

/** The page as a fresh tab finds it: key set stored, nothing open. */
async function freshTab() {
	cleanup();
	vault.reset();
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	render(VaultPage);
	await screen.findByTestId('vault-locked');
}

it('says so where the server has vaults off, and offers nothing', async () => {
	server.enabled = false;
	render(VaultPage);
	await screen.findByTestId('vault-off');
	expect(screen.queryByTestId('vault-setup')).toBeNull();
});

it('refuses a short or mistyped passphrase before anything is made', async () => {
	render(VaultPage);
	await screen.findByTestId('vault-setup');
	await type('vault-new-passphrase', 'short');
	await type('vault-repeat-passphrase', 'short');
	expect(disabled('vault-setup-next')).toBe(true);
	await type('vault-new-passphrase', PASSPHRASE);
	await type('vault-repeat-passphrase', PASSPHRASE + 'x');
	expect(disabled('vault-setup-next')).toBe(true);
	expect(screen.getByTestId('vault-passphrase-problem').textContent).toContain('not the same');
});

// The order is the point: a key set stored before its owner has the words
// on paper is one forgotten passphrase away from being lost for good.
it('stores nothing until words from the sheet were typed back', { timeout: 60_000 }, async () => {
	render(VaultPage);
	await screen.findByTestId('vault-setup');
	await type('vault-new-passphrase', PASSPHRASE);
	await type('vault-repeat-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-setup'));
	await screen.findByTestId('vault-sheet', undefined, LONG);
	const words = shownWords();
	expect(words).toHaveLength(24);
	expect(createVaultKeys).not.toHaveBeenCalled();

	await press('vault-sheet-next');
	expect(disabled('vault-check-finish')).toBe(true);
	await type('vault-check-word-0', 'zzzz');
	await type('vault-check-word-1', 'zzzz');
	await type('vault-check-word-2', 'zzzz');
	expect(disabled('vault-check-finish')).toBe(true);
	await fireEvent.submit(screen.getByTestId('vault-check'));
	expect(createVaultKeys).not.toHaveBeenCalled();

	await typeBack(words);
	expect(disabled('vault-check-finish')).toBe(false);
	await fireEvent.submit(screen.getByTestId('vault-check'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);
	expect(createVaultKeys).toHaveBeenCalledTimes(1);

	// What went to the server holds neither secret.
	const sent = JSON.stringify(vi.mocked(createVaultKeys).mock.calls[0][0]);
	expect(sent).not.toContain(PASSPHRASE);
	for (const word of words) expect(sent).not.toContain(`"${word}"`);
	expect(sent).not.toContain(words.join(' '));
});

it('throws an unfinished key set away on cancel', { timeout: 60_000 }, async () => {
	render(VaultPage);
	await screen.findByTestId('vault-setup');
	await type('vault-new-passphrase', PASSPHRASE);
	await type('vault-repeat-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-setup'));
	await screen.findByTestId('vault-sheet', undefined, LONG);
	await press('vault-sheet-cancel');
	await screen.findByTestId('vault-setup');
	expect(createVaultKeys).not.toHaveBeenCalled();
	expect(vault.state).toBe('none');
});

it('opens with the passphrase and not with another', { timeout: 60_000 }, async () => {
	await setUp();
	await freshTab();

	await type('vault-current-passphrase', 'not the passphrase!');
	await fireEvent.submit(screen.getByTestId('vault-locked'));
	await waitFor(
		() => expect(screen.getByTestId('vault-error').textContent).toContain('not right'),
		LONG
	);
	expect(vault.state).toBe('locked');

	await type('vault-current-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-locked'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);

	await press('vault-lock');
	await screen.findByTestId('vault-locked');
});

// The recovery sheet's promise, end to end through the page: a tab that
// has only the 24 words gets in, sets a passphrase, and that passphrase
// then opens the key in yet another tab while the forgotten one does not.
it('gets back in with the recovery phrase and a new passphrase', { timeout: 90_000 }, async () => {
	const words = await setUp();
	await freshTab();
	await press('vault-forgot');

	await type('vault-recovery-input', words.slice(0, 23).join(' '));
	await type('vault-new-passphrase', 'a brand new passphrase');
	await type('vault-repeat-passphrase', 'a brand new passphrase');
	await fireEvent.submit(screen.getByTestId('vault-recover'));
	await waitFor(
		() => expect(screen.getByTestId('vault-error').textContent).toContain('24 words'),
		LONG
	);
	expect(replaceVaultKeyWrap).not.toHaveBeenCalled();

	await type('vault-recovery-input', `  ${words.join('  ').toUpperCase()} `);
	await fireEvent.submit(screen.getByTestId('vault-recover'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);
	// The audit log tells a recovery from an ordinary change by this.
	expect(vi.mocked(replaceVaultKeyWrap).mock.calls[0][0]).toBe('passphrase');
	expect(vi.mocked(replaceVaultKeyWrap).mock.calls[0][1].unlocked_with).toBe('recovery');

	await freshTab();
	await type('vault-current-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-locked'));
	await waitFor(() => expect(screen.getByTestId('vault-error')).toBeTruthy(), LONG);
	await type('vault-current-passphrase', 'a brand new passphrase');
	await fireEvent.submit(screen.getByTestId('vault-locked'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);
});

// A new phrase replaces the old one only after it was typed back, and
// asks for the passphrase although the vault is open: an unattended open
// tab must not be enough to take somebody's recovery away.
it(
	'replaces the recovery phrase only once the new one was typed back',
	{ timeout: 90_000 },
	async () => {
		const old = await setUp();
		await press('vault-new-phrase-open');
		await type('vault-current-passphrase', 'not the passphrase!');
		await fireEvent.submit(screen.getByTestId('vault-new-phrase'));
		await waitFor(() => expect(screen.getByTestId('vault-error')).toBeTruthy(), LONG);

		await type('vault-current-passphrase', PASSPHRASE);
		await fireEvent.submit(screen.getByTestId('vault-new-phrase'));
		await screen.findByTestId('vault-sheet', undefined, LONG);
		const fresh = shownWords();
		expect(fresh).not.toEqual(old);
		expect(replaceVaultKeyWrap).not.toHaveBeenCalled();

		await press('vault-sheet-next');
		await typeBack(fresh);
		await fireEvent.submit(screen.getByTestId('vault-check'));
		await screen.findByTestId('vault-unlocked', undefined, LONG);
		expect(vi.mocked(replaceVaultKeyWrap).mock.calls[0][0]).toBe('recovery');

		// The old words are dead, the new ones open.
		await freshTab();
		await press('vault-forgot');
		await type('vault-new-passphrase', 'a brand new passphrase');
		await type('vault-repeat-passphrase', 'a brand new passphrase');
		await type('vault-recovery-input', old.join(' '));
		await fireEvent.submit(screen.getByTestId('vault-recover'));
		await waitFor(
			() => expect(screen.getByTestId('vault-error').textContent).toContain('does not open'),
			LONG
		);
		await type('vault-recovery-input', fresh.join(' '));
		await fireEvent.submit(screen.getByTestId('vault-recover'));
		await screen.findByTestId('vault-unlocked', undefined, LONG);
	}
);

it('changes the passphrase only with the current one', { timeout: 90_000 }, async () => {
	await setUp();
	await press('vault-change-open');
	await type('vault-current-passphrase', 'not the passphrase!');
	await type('vault-new-passphrase', 'a brand new passphrase');
	await type('vault-repeat-passphrase', 'a brand new passphrase');
	await fireEvent.submit(screen.getByTestId('vault-change'));
	await waitFor(() => expect(screen.getByTestId('vault-error')).toBeTruthy(), LONG);
	expect(replaceVaultKeyWrap).not.toHaveBeenCalled();
	// A wrong guess does not close what was open.
	expect(vault.state).toBe('unlocked');

	await type('vault-current-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vault-change'));
	await screen.findByTestId('vault-unlocked', undefined, LONG);
	expect(vi.mocked(replaceVaultKeyWrap).mock.calls[0][1].unlocked_with).toBe('passphrase');
});

it('closes on sign-out', { timeout: 60_000 }, async () => {
	await setUp();
	expect(vault.state).toBe('unlocked');
	vault.reset();
	expect(vault.state).toBe('unknown');
	const worker = await import('$lib/vault/vaultClient');
	await waitFor(async () => expect((await worker.vaultCall({ op: 'state' })).unlocked).toBe(false));
});

// An opened key in a tab somebody walked away from is the plainest way to
// lose a vault to whoever sits down next.
it(
	'locks by itself after 15 minutes without a key press or a pointer',
	{ timeout: 60_000 },
	async () => {
		await setUp();
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		try {
			// Any use of the app starts the 15 minutes again.
			window.dispatchEvent(new Event('keydown'));
			vi.advanceTimersByTime(IDLE_LOCK_MS - 1);
			expect(vault.state).toBe('unlocked');
			window.dispatchEvent(new Event('pointerdown'));
			vi.advanceTimersByTime(IDLE_LOCK_MS - 1);
			expect(vault.state).toBe('unlocked');
			vi.advanceTimersByTime(1);
		} finally {
			vi.useRealTimers();
		}
		await waitFor(() => expect(vault.state).toBe('locked'));
		await screen.findByTestId('vault-locked');
	}
);
