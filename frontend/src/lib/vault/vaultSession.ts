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
	type VaultKeyWrapInput,
	fromBase64,
	toBase64
} from './vaultCrypto';
import {
	createDriveKey,
	decryptFile,
	encryptFile,
	forgetDrive,
	openDriveKey,
	openMeta,
	sealMeta,
	type MetaPlace,
	type OpenDrive,
	type VaultMeta
} from './vaultDriveCrypto';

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
	| { op: 'state' }
	/** Make a vault's key, wrapped to the opened key set, and its encrypted name. */
	| { op: 'driveCreate'; driveId: string; name: string }
	/** Open a vault's key from the person's wrapped copy. Kept until `lock`. */
	| {
			op: 'driveOpen';
			driveId: string;
			keyVersion: number;
			wrap: string;
			signature: string;
			wrappedBy: string;
	  }
	| { op: 'metaSeal'; driveId: string; place: MetaPlace; meta: VaultMeta }
	/** Opens many names at once: one message per folder listing, not per row. */
	| { op: 'metaOpen'; driveId: string; items: { place: MetaPlace; encMeta: string }[] }
	| { op: 'fileSeal'; driveId: string; fileId: string; source: Blob }
	| { op: 'fileOpen'; driveId: string; fileId: string; source: Blob; type?: string };

export type VaultResult =
	| { op: 'create'; request: NewVaultKeys; recoveryPhrase: string }
	| { op: 'passphraseWrap'; wrap: VaultKeyWrapInput; verifier: string }
	| { op: 'recoveryWrap'; wrap: VaultKeyWrapInput; verifier: string; recoveryPhrase: string }
	| { op: 'state'; unlocked: boolean; userId: string | null }
	| { op: 'driveCreate'; wrap: string; signature: string; encMeta: string }
	| { op: 'driveOpen' }
	| { op: 'metaSeal'; encMeta: string }
	/** `null` where a box does not open at its place: shown as unreadable. */
	| { op: 'metaOpen'; metas: (VaultMeta | null)[] }
	| { op: 'fileSeal'; sealed: Blob }
	| { op: 'fileOpen'; plain: Blob }
	| { op: 'adopt' | 'discard' | 'unlock' | 'lock' };

export type VaultAnswer =
	| { ok: true; result: VaultResult }
	| { ok: false; code: VaultErrorCode | 'locked' };

export class VaultSession {
	#open: UnlockedVault | null = null;
	/** Made by `create`, waiting for the server to have stored it. */
	#made: UnlockedVault | null = null;
	/** Vault keys opened since the key set was, by vault id. */
	#drives = new Map<string, OpenDrive>();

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
			case 'driveCreate': {
				const owner = this.#need();
				const made = await createDriveKey({ owner, driveId: req.driveId });
				let encMeta: Uint8Array<ArrayBuffer>;
				try {
					encMeta = await sealMeta(
						made.drive,
						{ kind: 'drive', itemId: req.driveId },
						{ name: req.name }
					);
				} catch (e) {
					forgetDrive(made.drive);
					throw e;
				}
				this.#keep(made.drive);
				return {
					op: 'driveCreate',
					wrap: toBase64(made.wrap),
					signature: toBase64(made.signature),
					encMeta: toBase64(encMeta)
				};
			}
			case 'driveOpen': {
				const recipient = this.#need();
				// A personal vault's key is wrapped by its owner, to its owner.
				// A wrap that says anybody else made it has no key here to be
				// checked against, and is refused rather than trusted.
				if (req.wrappedBy !== recipient.userId) {
					throw new VaultError('unsupported', 'vault key from another person');
				}
				const drive = await openDriveKey({
					recipient,
					sender: { userId: recipient.userId, sigPublic: recipient.sigPublic },
					driveId: req.driveId,
					keyVersion: req.keyVersion,
					wrap: fromBase64(req.wrap),
					signature: fromBase64(req.signature)
				});
				this.#keep(drive);
				return { op: 'driveOpen' };
			}
			case 'metaSeal': {
				const encMeta = await sealMeta(this.#drive(req.driveId), req.place, req.meta);
				return { op: 'metaSeal', encMeta: toBase64(encMeta) };
			}
			case 'metaOpen': {
				const drive = this.#drive(req.driveId);
				const metas: (VaultMeta | null)[] = [];
				for (const item of req.items) {
					let box: Uint8Array<ArrayBuffer> | null = null;
					try {
						box = fromBase64(item.encMeta);
					} catch {
						// Not base64: unreadable like any other box that does not open.
					}
					metas.push(box ? await openMeta(drive, item.place, box) : null);
				}
				return { op: 'metaOpen', metas };
			}
			case 'fileSeal': {
				const sealed = await encryptFile({
					drive: this.#drive(req.driveId),
					fileId: req.fileId,
					source: req.source
				});
				return { op: 'fileSeal', sealed };
			}
			case 'fileOpen': {
				const plain = await decryptFile({
					drive: this.#drive(req.driveId),
					fileId: req.fileId,
					source: req.source,
					type: req.type
				});
				return { op: 'fileOpen', plain };
			}
		}
	}

	#drive(driveId: string): OpenDrive {
		this.#need();
		const drive = this.#drives.get(driveId);
		if (!drive) throw new Locked();
		return drive;
	}

	#keep(drive: OpenDrive) {
		const before = this.#drives.get(drive.driveId);
		if (before) forgetDrive(before);
		this.#drives.set(drive.driveId, drive);
	}

	#need(): UnlockedVault {
		if (!this.#open) throw new Locked();
		return this.#open;
	}

	#close() {
		if (this.#open) forget(this.#open);
		this.#open = null;
		// Vault keys were opened with that key set and go with it.
		for (const drive of this.#drives.values()) forgetDrive(drive);
		this.#drives.clear();
	}

	#dropMade() {
		if (this.#made) forget(this.#made);
		this.#made = null;
	}
}

class Locked extends Error {}
