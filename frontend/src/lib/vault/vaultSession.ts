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
	driveFromKey,
	encryptFile,
	forgetDrive,
	openDriveKey,
	openMeta,
	sealMeta,
	wrapDriveKey,
	type MetaPlace,
	type OpenDrive,
	type VaultMeta
} from './vaultDriveCrypto';
import {
	checkPersonKeys,
	keyHash,
	openPreviousKey,
	sealPreviousKey,
	securityNumber,
	signPin,
	verifyPin,
	type PersonKeys
} from './vaultSharingCrypto';

/** Another person's public keys as the server sent them, in base64. */
export interface PersonKeysWire {
	userId: string;
	format: number;
	kemPublic: string;
	sigPublic: string;
	keyProof: string;
}

/** A record that the opened key set has seen a key for a person. */
export interface PinWire {
	keyHash: string;
	signature: string;
}

/**
 * `known`: the key the person had when last seen. `new`: first meeting,
 * with a pin to store. `changed`: not the key seen before; nothing is
 * wrapped to it and nothing signed with it is accepted.
 */
export type PersonStatus = 'new' | 'known' | 'changed';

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
	/**
	 * Open a vault's key from the person's wrapped copy, and its earlier
	 * keys from `history` (newest first). Kept until `lock`. A copy made
	 * by somebody else opens only after `personCheck` accepted their key.
	 */
	| {
			op: 'driveOpen';
			driveId: string;
			keyVersion: number;
			wrap: string;
			signature: string;
			wrappedBy: string;
			history?: { keyVersion: number; sealed: string }[];
	  }
	/** `keyVersion`: which of the vault's keys sealed the box. Absent: the current one. */
	| { op: 'metaSeal'; driveId: string; place: MetaPlace; meta: VaultMeta }
	/** Opens many names at once: one message per folder listing, not per row. */
	| {
			op: 'metaOpen';
			driveId: string;
			items: { place: MetaPlace; encMeta: string; keyVersion?: number }[];
	  }
	| { op: 'fileSeal'; driveId: string; fileId: string; source: Blob }
	| { op: 'fileOpen'; driveId: string; fileId: string; source: Blob; type?: string }
	/**
	 * Check another person's public keys against what was seen before.
	 * `pin` is what the server stored, `localHash` what this browser did.
	 */
	| { op: 'personCheck'; person: PersonKeysWire; pin?: PinWire; localHash?: string }
	/** The opened key set's own security number, to read to somebody else. */
	| { op: 'ownNumber' }
	/** A copy of an open vault's current key for a person `personCheck` accepted. */
	| { op: 'driveShare'; driveId: string; recipientId: string }
	/**
	 * Make the vault's next key, for the opened key set and `recipientIds`
	 * (all accepted by `personCheck`). Not in use until `driveRotateDone`.
	 */
	| { op: 'driveRotate'; driveId: string; name: string; recipientIds: string[] }
	/** The server took the new key (`stored`), or did not: then it is thrown away. */
	| { op: 'driveRotateDone'; driveId: string; stored: boolean };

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
	| {
			op: 'personCheck';
			status: PersonStatus;
			keyHash: string;
			securityNumber: string;
			/** With `new`: store it, on the server and in this browser. */
			pin?: PinWire;
	  }
	| { op: 'ownNumber'; securityNumber: string }
	| { op: 'driveShare'; keyVersion: number; wrap: string; signature: string }
	| {
			op: 'driveRotate';
			keyVersion: number;
			encMeta: string;
			previousKey: string;
			wraps: { userId: string; wrap: string; signature: string }[];
	  }
	| { op: 'adopt' | 'discard' | 'unlock' | 'lock' | 'driveRotateDone' };

export type VaultAnswer =
	| { ok: true; result: VaultResult }
	| { ok: false; code: VaultErrorCode | 'locked' };

export class VaultSession {
	#open: UnlockedVault | null = null;
	/** Made by `create`, waiting for the server to have stored it. */
	#made: UnlockedVault | null = null;
	/** Vault keys opened since the key set was: by vault id, then key version. */
	#drives = new Map<string, Map<number, OpenDrive>>();
	/** The version new items are written under, by vault id. */
	#current = new Map<string, number>();
	/** People whose keys `personCheck` accepted since the key set was opened. */
	#people = new Map<string, PersonKeys>();
	/** A vault's next key, made and not yet stored by the server. */
	#next = new Map<string, OpenDrive>();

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
				this.#keep(req.driveId, new Map([[made.drive.keyVersion, made.drive]]), 1);
				return {
					op: 'driveCreate',
					wrap: toBase64(made.wrap),
					signature: toBase64(made.signature),
					encMeta: toBase64(encMeta)
				};
			}
			case 'driveOpen': {
				const recipient = this.#need();
				// A copy made by the person themselves is checked against their
				// own key. One made by somebody else needs that person's key,
				// accepted by `personCheck` first: without it there is nothing
				// to check the signature against, and it is refused, not trusted.
				const sender =
					req.wrappedBy === recipient.userId
						? { userId: recipient.userId, sigPublic: recipient.sigPublic }
						: this.#people.get(req.wrappedBy);
				if (!sender) throw new VaultError('unsupported', 'vault key from an unchecked person');
				const drive = await openDriveKey({
					recipient,
					sender: { userId: sender.userId, sigPublic: sender.sigPublic },
					driveId: req.driveId,
					keyVersion: req.keyVersion,
					wrap: fromBase64(req.wrap),
					signature: fromBase64(req.signature)
				});
				const versions = new Map<number, OpenDrive>([[drive.keyVersion, drive]]);
				// Earlier keys, each under its successor. One that does not open
				// stops the walk: what was sealed under it and below shows as
				// unreadable, and everything newer still opens.
				let newer = drive;
				const history = [...(req.history ?? [])].sort((a, b) => b.keyVersion - a.keyVersion);
				for (const step of history) {
					if (step.keyVersion !== newer.keyVersion - 1) break;
					try {
						newer = await openPreviousKey(newer, fromBase64(step.sealed));
					} catch {
						break;
					}
					versions.set(newer.keyVersion, newer);
				}
				this.#keep(req.driveId, versions, drive.keyVersion);
				return { op: 'driveOpen' };
			}
			case 'metaSeal': {
				const encMeta = await sealMeta(this.#drive(req.driveId), req.place, req.meta);
				return { op: 'metaSeal', encMeta: toBase64(encMeta) };
			}
			case 'metaOpen': {
				this.#drive(req.driveId);
				const metas: (VaultMeta | null)[] = [];
				for (const item of req.items) {
					const drive = this.#driveAt(req.driveId, item.keyVersion);
					let box: Uint8Array<ArrayBuffer> | null = null;
					try {
						box = fromBase64(item.encMeta);
					} catch {
						// Not base64: unreadable like any other box that does not open.
					}
					metas.push(box && drive ? await openMeta(drive, item.place, box) : null);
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
				this.#drive(req.driveId);
				// The header says, in the clear, which of the vault's keys
				// sealed the file. A lie there fails at the first tag.
				const head = new DataView(await req.source.slice(0, 9).arrayBuffer());
				const drive = head.byteLength === 9 ? this.#driveAt(req.driveId, head.getUint32(5)) : null;
				if (!drive) throw new VaultError('tampered', 'file key version');
				const plain = await decryptFile({
					drive,
					fileId: req.fileId,
					source: req.source,
					type: req.type
				});
				return { op: 'fileOpen', plain };
			}
			case 'personCheck': {
				const owner = this.#need();
				const person: PersonKeys = {
					userId: req.person.userId,
					format: req.person.format,
					kemPublic: fromBase64(req.person.kemPublic),
					sigPublic: fromBase64(req.person.sigPublic),
					keyProof: fromBase64(req.person.keyProof)
				};
				await checkPersonKeys(person);
				const hash = await keyHash(person);
				const hashText = toBase64(hash);
				const number = await securityNumber(hash);
				// What was seen before: this browser's own note, and the pin
				// on the server if this key set signed it. A pin that is not
				// ours counts for nothing, as if there were none.
				const seen: string[] = [];
				if (req.localHash) seen.push(req.localHash);
				if (req.pin) {
					let pinned: Uint8Array<ArrayBuffer> | null = null;
					let signature: Uint8Array<ArrayBuffer> | null = null;
					try {
						pinned = fromBase64(req.pin.keyHash);
						signature = fromBase64(req.pin.signature);
					} catch {
						// Not base64: no pin.
					}
					if (pinned && signature && (await verifyPin(owner, person.userId, pinned, signature))) {
						seen.push(toBase64(pinned));
					}
				}
				if (seen.some((h) => h !== hashText)) {
					this.#people.delete(person.userId);
					return {
						op: 'personCheck',
						status: 'changed',
						keyHash: hashText,
						securityNumber: number
					};
				}
				this.#people.set(person.userId, person);
				if (seen.length > 0) {
					return { op: 'personCheck', status: 'known', keyHash: hashText, securityNumber: number };
				}
				return {
					op: 'personCheck',
					status: 'new',
					keyHash: hashText,
					securityNumber: number,
					pin: {
						keyHash: hashText,
						signature: toBase64(await signPin(owner, person.userId, hash))
					}
				};
			}
			case 'ownNumber': {
				const own = this.#need();
				// The proof is not part of the number, so none is needed here.
				const hash = await keyHash({
					userId: own.userId,
					format: own.format,
					kemPublic: own.kemPublic,
					sigPublic: own.sigPublic,
					keyProof: new Uint8Array(0)
				});
				return { op: 'ownNumber', securityNumber: await securityNumber(hash) };
			}
			case 'driveShare': {
				const sender = this.#need();
				const drive = this.#drive(req.driveId);
				const wrapped = await wrapDriveKey({
					sender,
					// To oneself: the opened key set, which needs no check.
					recipient:
						req.recipientId === sender.userId
							? { userId: sender.userId, kemPublic: sender.kemPublic }
							: this.#person(req.recipientId),
					drive
				});
				return {
					op: 'driveShare',
					keyVersion: drive.keyVersion,
					wrap: toBase64(wrapped.wrap),
					signature: toBase64(wrapped.signature)
				};
			}
			case 'driveRotate': {
				const sender = this.#need();
				const previous = this.#drive(req.driveId);
				const recipients = [...new Set(req.recipientIds)]
					.filter((id) => id !== sender.userId)
					.map((id) => this.#person(id));
				const next = await driveFromKey(
					crypto.getRandomValues(new Uint8Array(32)),
					req.driveId,
					previous.keyVersion + 1
				);
				try {
					const wraps: { userId: string; wrap: string; signature: string }[] = [];
					for (const recipient of [
						{ userId: sender.userId, kemPublic: sender.kemPublic },
						...recipients
					]) {
						const wrapped = await wrapDriveKey({ sender, recipient, drive: next });
						wraps.push({
							userId: recipient.userId,
							wrap: toBase64(wrapped.wrap),
							signature: toBase64(wrapped.signature)
						});
					}
					const encMeta = await sealMeta(
						next,
						{ kind: 'drive', itemId: req.driveId },
						{ name: req.name }
					);
					const previousKey = await sealPreviousKey(next, previous);
					this.#dropNext(req.driveId);
					this.#next.set(req.driveId, next);
					return {
						op: 'driveRotate',
						keyVersion: next.keyVersion,
						encMeta: toBase64(encMeta),
						previousKey: toBase64(previousKey),
						wraps
					};
				} catch (e) {
					forgetDrive(next);
					throw e;
				}
			}
			case 'driveRotateDone': {
				const next = this.#next.get(req.driveId);
				const versions = this.#drives.get(req.driveId);
				if (req.stored && next && versions) {
					this.#next.delete(req.driveId);
					versions.set(next.keyVersion, next);
					this.#current.set(req.driveId, next.keyVersion);
				} else {
					this.#dropNext(req.driveId);
				}
				return { op: 'driveRotateDone' };
			}
		}
	}

	/** The vault's current key: what new and changed items are sealed under. */
	#drive(driveId: string): OpenDrive {
		this.#need();
		const drive = this.#driveAt(driveId, this.#current.get(driveId));
		if (!drive) throw new Locked();
		return drive;
	}

	/** The vault's key of one version; the current one when none is named. */
	#driveAt(driveId: string, keyVersion: number | undefined): OpenDrive | null {
		const version = keyVersion ?? this.#current.get(driveId);
		if (version === undefined) return null;
		return this.#drives.get(driveId)?.get(version) ?? null;
	}

	#person(userId: string): PersonKeys {
		const person = this.#people.get(userId);
		// Never wrap a key to somebody whose public key was not checked.
		if (!person) throw new VaultError('unsupported', 'unchecked person');
		return person;
	}

	#keep(driveId: string, versions: Map<number, OpenDrive>, current: number) {
		const before = this.#drives.get(driveId);
		if (before) for (const drive of before.values()) forgetDrive(drive);
		this.#drives.set(driveId, versions);
		this.#current.set(driveId, current);
		this.#dropNext(driveId);
	}

	#dropNext(driveId: string) {
		const next = this.#next.get(driveId);
		if (next) forgetDrive(next);
		this.#next.delete(driveId);
	}

	#need(): UnlockedVault {
		if (!this.#open) throw new Locked();
		return this.#open;
	}

	#close() {
		if (this.#open) forget(this.#open);
		this.#open = null;
		// Vault keys were opened with that key set and go with it.
		for (const versions of this.#drives.values()) {
			for (const drive of versions.values()) forgetDrive(drive);
		}
		this.#drives.clear();
		this.#current.clear();
		for (const next of this.#next.values()) forgetDrive(next);
		this.#next.clear();
		// So do the people it accepted: the next key set checks them itself.
		this.#people.clear();
	}

	#dropMade() {
		if (this.#made) forget(this.#made);
		this.#made = null;
	}
}

class Locked extends Error {}
