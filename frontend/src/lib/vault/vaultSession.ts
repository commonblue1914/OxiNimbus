/**
 * What the vault worker does, without the worker around it.
 *
 * One opened key set at most. The page never receives it: it sends a
 * secret in, and gets back what may be shown (the recovery phrase, once)
 * or sent to the server (wrapped copies and the verifier). Kept apart from
 * `vaultWorker.ts` so tests can drive it without a worker.
 *
 * Messages and answers: `VaultRequest`, `VaultAnswer`.
 * Design: `docs/architecture/vault-keys.md`.
 */
import {
	VaultError,
	createVaultKeys,
	forget,
	newPassphraseWrap,
	newRecoveryWrap,
	unlockVaultKeys,
	type NewVaultKeys,
	type StoredVaultKeys,
	type UnlockSecret,
	type UnlockedVault,
	type VaultErrorCode,
	type VaultKeyWrapInput
} from './vaultCrypto';

export type VaultRequest =
	/** Make a first key set. Not opened until `adopt`. */
	| { op: 'create'; userId: string; passphrase: string }
	/** The server stored what `create` made: it is the opened key set now. */
	| { op: 'adopt' }
	/** The server did not store it, or the person stopped: throw it away. */
	| { op: 'discard' }
	| { op: 'unlock'; userId: string; keys: StoredVaultKeys; secret: UnlockSecret }
	| { op: 'lock' }
	| { op: 'passphraseWrap'; passphrase: string }
	| { op: 'recoveryWrap' }
	| { op: 'state' };

export type VaultResult =
	| { op: 'create'; request: NewVaultKeys; recoveryPhrase: string }
	| { op: 'passphraseWrap'; wrap: VaultKeyWrapInput; verifier: string }
	| { op: 'recoveryWrap'; wrap: VaultKeyWrapInput; verifier: string; recoveryPhrase: string }
	| { op: 'state'; unlocked: boolean; userId: string | null }
	| { op: 'adopt' | 'discard' | 'unlock' | 'lock' };

export type VaultAnswer =
	| { ok: true; result: VaultResult }
	| { ok: false; code: VaultErrorCode | 'locked' };

export class VaultSession {
	#open: UnlockedVault | null = null;
	/** Made by `create`, waiting for the server to have stored it. */
	#made: UnlockedVault | null = null;

	async handle(req: VaultRequest): Promise<VaultAnswer> {
		try {
			return { ok: true, result: await this.#run(req) };
		} catch (e) {
			if (e instanceof Locked) return { ok: false, code: 'locked' };
			if (e instanceof VaultError) return { ok: false, code: e.code };
			// Anything else is a fault in this code or the browser. Its text
			// could quote key material, so it does not travel.
			return { ok: false, code: 'failed' };
		}
	}

	async #run(req: VaultRequest): Promise<VaultResult> {
		switch (req.op) {
			case 'create': {
				this.#dropMade();
				const made = await createVaultKeys({ userId: req.userId, passphrase: req.passphrase });
				this.#made = made.unlocked;
				return { op: 'create', request: made.request, recoveryPhrase: made.recoveryPhrase };
			}
			case 'adopt': {
				if (!this.#made) throw new Locked();
				this.#close();
				this.#open = this.#made;
				this.#made = null;
				return { op: 'adopt' };
			}
			case 'discard':
				this.#dropMade();
				return { op: 'discard' };
			case 'unlock': {
				const opened = await unlockVaultKeys({
					userId: req.userId,
					keys: req.keys,
					secret: req.secret
				});
				this.#close();
				this.#open = opened;
				return { op: 'unlock' };
			}
			case 'lock':
				this.#close();
				this.#dropMade();
				return { op: 'lock' };
			case 'passphraseWrap': {
				const open = this.#need();
				const wrap = await newPassphraseWrap(open, req.passphrase);
				return { op: 'passphraseWrap', wrap, verifier: open.verifier };
			}
			case 'recoveryWrap': {
				const open = this.#need();
				const { wrap, recoveryPhrase } = await newRecoveryWrap(open);
				return { op: 'recoveryWrap', wrap, verifier: open.verifier, recoveryPhrase };
			}
			case 'state':
				return { op: 'state', unlocked: this.#open !== null, userId: this.#open?.userId ?? null };
		}
	}

	#need(): UnlockedVault {
		if (!this.#open) throw new Locked();
		return this.#open;
	}

	#close() {
		if (this.#open) forget(this.#open);
		this.#open = null;
	}

	#dropMade() {
		if (this.#made) forget(this.#made);
		this.#made = null;
	}
}

class Locked extends Error {}
