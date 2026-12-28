/**
 * What sharing a vault adds to `vaultDriveCrypto.ts`: checking another
 * person's public keys, remembering them, and keeping earlier vault keys
 * reachable after a key is replaced.
 *
 * Runs in the vault worker. Layouts: `docs/architecture/vault-sharing.md`.
 * A second implementation checks the vectors (`scripts/gen-vault-sharing-vectors.py`).
 */
import {
	CONTEXT,
	NONCE_LEN,
	VaultError,
	concat,
	formatOfKemPublic,
	hkdf,
	open,
	seal,
	sha256,
	systemRng,
	utf8,
	uuidBytes,
	verifyKeyProof,
	verifySignature,
	type Rng,
	type UnlockedVault
} from './vaultCrypto';
import { driveFromKey, type OpenDrive } from './vaultDriveCrypto';

/** Version byte, nonce and the box of a 32-byte key. */
export const KEY_HISTORY_BOX_LEN = 1 + NONCE_LEN + 32 + 16;
const HISTORY_FORMAT = 1;

/** The public halves of a person's key set, as the server hands them out. */
export interface PersonKeys {
	userId: string;
	format: number;
	kemPublic: Uint8Array<ArrayBuffer>;
	sigPublic: Uint8Array<ArrayBuffer>;
	keyProof: Uint8Array<ArrayBuffer>;
}

function u32(n: number): Uint8Array<ArrayBuffer> {
	const out = new Uint8Array(4);
	new DataView(out.buffer).setUint32(0, n, false);
	return out;
}

/**
 * Refuses public keys that do not hold together: a size that is no known
 * format, or a proof the signing key did not make. What is left to doubt
 * after this is only whether the pair is the person's, which the security
 * number answers.
 */
export async function checkPersonKeys(person: PersonKeys): Promise<void> {
	let format: number;
	try {
		format = formatOfKemPublic(person.kemPublic);
	} catch {
		throw new VaultError('unsupported', 'public key size');
	}
	if (format !== person.format) throw new VaultError('tampered', 'public key format');
	if (!(await verifyKeyProof(person))) throw new VaultError('tampered', 'public key proof');
}

/** One value that changes when any public half, or whose they are, changes. */
export async function keyHash(person: PersonKeys): Promise<Uint8Array<ArrayBuffer>> {
	return sha256(
		concat(
			utf8.encode(`${CONTEXT}key-hash`),
			new Uint8Array([0]),
			uuidBytes(person.userId),
			new Uint8Array([person.format >> 8, person.format & 0xff]),
			person.kemPublic,
			person.sigPublic
		)
	);
}

/**
 * Sixty digits two people read to each other, by phone or face to face,
 * to be sure the server gave each the other's real key. Twelve groups of
 * five, each from five bytes of a SHA-512, as Signal's safety numbers are.
 */
export async function securityNumber(hash: Uint8Array<ArrayBuffer>): Promise<string> {
	const digest = new Uint8Array(
		await crypto.subtle.digest(
			'SHA-512',
			concat(utf8.encode(`${CONTEXT}security-number`), new Uint8Array([0]), hash)
		)
	);
	const groups: string[] = [];
	for (let g = 0; g < 12; g++) {
		let n = 0n;
		for (let i = 0; i < 5; i++) n = (n << 8n) | BigInt(digest[g * 5 + i]);
		groups.push((n % 100000n).toString().padStart(5, '0'));
	}
	return groups.join(' ');
}

function pinMessage(
	ownerId: string,
	subjectId: string,
	hash: Uint8Array<ArrayBuffer>
): Uint8Array<ArrayBuffer> {
	return concat(
		utf8.encode(`${CONTEXT}key-pin`),
		new Uint8Array([0]),
		uuidBytes(ownerId),
		uuidBytes(subjectId),
		hash
	);
}

/** "I saw this key for this person", signed so the server cannot write one. */
export async function signPin(
	owner: UnlockedVault,
	subjectId: string,
	hash: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer>> {
	return new Uint8Array(
		await crypto.subtle.sign(
			{ name: 'Ed25519' },
			owner.ed25519Private,
			pinMessage(owner.userId, subjectId, hash)
		)
	);
}

export async function verifyPin(
	owner: UnlockedVault,
	subjectId: string,
	hash: Uint8Array<ArrayBuffer>,
	signature: Uint8Array<ArrayBuffer>
): Promise<boolean> {
	if (hash.length !== 32 || signature.length !== 64) return false;
	return verifySignature(owner.sigPublic, signature, pinMessage(owner.userId, subjectId, hash));
}

function historyAad(driveId: string, previous: number, next: number): Uint8Array<ArrayBuffer> {
	return concat(
		utf8.encode(`${CONTEXT}key-history|`),
		uuidBytes(driveId),
		u32(previous),
		u32(next)
	);
}

function historyKey(next: OpenDrive) {
	return hkdf(next.key, new Uint8Array(32), 'drive/key-history');
}

/**
 * The key being replaced, sealed under its successor. Whoever holds the
 * newest key walks back through these to open what was written earlier;
 * whoever was taken out holds no newer key and walks nowhere.
 */
export async function sealPreviousKey(
	next: OpenDrive,
	previous: OpenDrive,
	rng: Rng = systemRng
): Promise<Uint8Array<ArrayBuffer>> {
	if (next.driveId !== previous.driveId || next.keyVersion !== previous.keyVersion + 1) {
		throw new VaultError('failed', 'key history order');
	}
	const key = await historyKey(next);
	const box = await seal(
		key,
		rng(NONCE_LEN),
		previous.key,
		historyAad(next.driveId, previous.keyVersion, next.keyVersion)
	);
	key.fill(0);
	return concat(new Uint8Array([HISTORY_FORMAT]), box);
}

/** Opens the key one version below `next`. */
export async function openPreviousKey(
	next: OpenDrive,
	sealed: Uint8Array<ArrayBuffer>
): Promise<OpenDrive> {
	if (sealed.length !== KEY_HISTORY_BOX_LEN) throw new VaultError('tampered', 'key history size');
	if (sealed[0] !== HISTORY_FORMAT) throw new VaultError('unsupported', 'key history format');
	const key = await historyKey(next);
	const previous = await open(
		key,
		sealed.slice(1),
		historyAad(next.driveId, next.keyVersion - 1, next.keyVersion)
	);
	key.fill(0);
	if (!previous) throw new VaultError('tampered', 'key history');
	return driveFromKey(previous, next.driveId, next.keyVersion - 1);
}
