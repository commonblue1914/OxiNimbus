/**
 * A person's vault key: whether they have one, and whether it is open in
 * this tab.
 *
 * The opened key set itself is in the vault worker (`lib/vault/`), never
 * here. This store holds the state the screens show and runs the steps
 * that involve both the worker and the server, in the one order that
 * leaves nothing half done:
 *
 * - a first key set is made in the worker, its recovery phrase is shown
 *   and typed back, and only then is anything stored;
 * - a wrapped copy is replaced on the server before the page says so.
 *
 * It closes by itself after `IDLE_LOCK_MS` without a pointer or a key
 * press, and on sign-out (`session.reset`).
 * Design: `docs/architecture/vault-keys.md`.
 */
import {
	createVaultKeys as storeVaultKeys,
	fetchVaultKeys,
	fetchVaultStatus,
	replaceVaultKeyWrap,
	type VaultKeysDto
} from '$lib/api/endpoints/vault';
import { vaultCall } from '$lib/vault/vaultClient';
import type { NewVaultKeys } from '$lib/vault/vaultCrypto';

/** How long an opened vault stays open with nobody at the keyboard. */
export const IDLE_LOCK_MS = 15 * 60 * 1000;

export type VaultState =
	/** Not asked yet. */
	| 'unknown'
	/** The server has vault keys off. */
	| 'off'
	/** On, and this person has no key set. */
	| 'none'
	| 'locked'
	| 'unlocked';

class VaultStore {
	state = $state<VaultState>('unknown');
	/** When the key set was made and last changed, for the page. */
	keys = $state.raw<VaultKeysDto | null>(null);

	#userId: string | null = null;
	/** Made by `beginSetup`, not yet stored. */
	#pending: NewVaultKeys | null = null;
	/** A new recovery wrap, shown but not yet stored. */
	#pendingRecovery: { wrap: NewVaultKeys['wraps']['recovery']; verifier: string } | null = null;
	#idle: ReturnType<typeof setTimeout> | null = null;
	#watching = false;

	/** Ask the server. Keeps an opened vault open. */
	async load(userId: string): Promise<void> {
		if (this.#userId && this.#userId !== userId) await this.lock();
		this.#userId = userId;
		const status = await fetchVaultStatus();
		if (!status.enabled) {
			this.state = 'off';
			this.keys = null;
			return;
		}
		this.keys = status.has_keys ? await fetchVaultKeys() : null;
		if (!this.keys) {
			this.state = 'none';
			return;
		}
		const worker = await vaultCall({ op: 'state' });
		this.#setOpen(worker.unlocked && worker.userId === userId);
	}

	/**
	 * First step of setting up: make the key set and hand back the recovery
	 * phrase to show. Nothing is stored yet.
	 */
	async beginSetup(passphrase: string): Promise<string> {
		const made = await vaultCall({ op: 'create', userId: this.#needUser(), passphrase });
		this.#pending = made.request;
		return made.recoveryPhrase;
	}

	/** Second step, once the person has shown they kept the phrase. */
	async finishSetup(): Promise<void> {
		if (!this.#pending) throw new Error('no key set waiting');
		this.keys = await storeVaultKeys(this.#pending);
		this.#pending = null;
		await vaultCall({ op: 'adopt' });
		this.#setOpen(true);
	}

	async cancelSetup(): Promise<void> {
		this.#pending = null;
		await vaultCall({ op: 'discard' });
	}

	async unlock(passphrase: string): Promise<void> {
		await vaultCall({
			op: 'unlock',
			userId: this.#needUser(),
			keys: this.#needKeys(),
			secret: { passphrase }
		});
		this.#setOpen(true);
	}

	async lock(): Promise<void> {
		this.#pendingRecovery = null;
		await vaultCall({ op: 'lock' });
		if (this.state === 'unlocked') this.#setOpen(false);
	}

	/**
	 * Check the current passphrase, then replace it. The check is made even
	 * with the vault open, so that an unattended open tab is not enough to
	 * take the vault over.
	 */
	async changePassphrase(current: string, next: string): Promise<void> {
		await this.unlock(current);
		await this.#storePassphrase(next, 'passphrase');
	}

	/** Open with the recovery phrase and set a new passphrase. */
	async recover(recoveryPhrase: string, newPassphrase: string): Promise<void> {
		await vaultCall({
			op: 'unlock',
			userId: this.#needUser(),
			keys: this.#needKeys(),
			secret: { recoveryPhrase }
		});
		this.#setOpen(true);
		await this.#storePassphrase(newPassphrase, 'recovery');
	}

	/**
	 * First step of a new recovery phrase: check the passphrase, make the
	 * phrase and hand it back to show. The old one works until `finish`.
	 */
	async beginNewRecoveryPhrase(passphrase: string): Promise<string> {
		await this.unlock(passphrase);
		const made = await vaultCall({ op: 'recoveryWrap' });
		this.#pendingRecovery = { wrap: made.wrap, verifier: made.verifier };
		return made.recoveryPhrase;
	}

	/** Second step: from here on only the new phrase works. */
	async finishNewRecoveryPhrase(): Promise<void> {
		if (!this.#pendingRecovery) throw new Error('no recovery phrase waiting');
		const { wrap, verifier } = this.#pendingRecovery;
		await replaceVaultKeyWrap('recovery', { verifier, unlocked_with: 'passphrase', wrap });
		this.#pendingRecovery = null;
		this.keys = await fetchVaultKeys();
	}

	cancelNewRecoveryPhrase(): void {
		this.#pendingRecovery = null;
	}

	/** Sign-out: close, and forget whose it was. */
	reset(): void {
		const wasOpen = this.state === 'unlocked' || this.#pending !== null;
		this.#pending = null;
		this.#pendingRecovery = null;
		this.#userId = null;
		this.keys = null;
		this.state = 'unknown';
		this.#stopIdle();
		// Only when there is something to close: a sign-out must not start
		// the worker for somebody who never opened a vault.
		if (wasOpen) void vaultCall({ op: 'lock' }).catch(() => {});
	}

	async #storePassphrase(passphrase: string, unlockedWith: 'passphrase' | 'recovery') {
		const made = await vaultCall({ op: 'passphraseWrap', passphrase });
		await replaceVaultKeyWrap('passphrase', {
			verifier: made.verifier,
			unlocked_with: unlockedWith,
			wrap: made.wrap
		});
		this.keys = await fetchVaultKeys();
	}

	#needUser(): string {
		if (!this.#userId) throw new Error('vault store not loaded');
		return this.#userId;
	}

	#needKeys(): VaultKeysDto {
		if (!this.keys) throw new Error('no key set');
		return this.keys;
	}

	#setOpen(open: boolean) {
		this.state = open ? 'unlocked' : 'locked';
		if (open) this.#startIdle();
		else this.#stopIdle();
	}

	#touch = () => {
		if (this.#idle) clearTimeout(this.#idle);
		this.#idle = setTimeout(() => void this.lock().catch(() => {}), IDLE_LOCK_MS);
	};

	#startIdle() {
		this.#touch();
		if (this.#watching || typeof window === 'undefined') return;
		this.#watching = true;
		window.addEventListener('pointerdown', this.#touch, { passive: true });
		window.addEventListener('keydown', this.#touch, { passive: true });
	}

	#stopIdle() {
		if (this.#idle) clearTimeout(this.#idle);
		this.#idle = null;
		if (!this.#watching) return;
		this.#watching = false;
		window.removeEventListener('pointerdown', this.#touch);
		window.removeEventListener('keydown', this.#touch);
	}
}

export const vault = new VaultStore();
