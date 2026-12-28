/**
 * Vault drives, format 1: everything the browser does to make a vault's
 * key, hand it to a person, and encrypt names and files under it.
 *
 * The server stores what this module produces and can open none of it.
 * Like `vaultCrypto.ts`, nothing here talks to the network or needs a
 * worker; the tests run it against fixed vectors.
 *
 * Three layers, each from published building blocks:
 *
 * - the vault key travels to a person in a hybrid KEM: X25519 and
 *   ML-KEM-1024 (ML-KEM-768 for a receiver whose key set is of the first
 *   format), combined the way X-Wing combines them (SHA3-256 over both
 *   shared secrets, the X25519 ciphertext and public key), then
 *   HKDF-SHA-256 and
 *   AES-256-GCM, and is signed with Ed25519 by whoever wrapped it;
 * - names and details are AES-256-GCM boxes bound to the vault, the item
 *   and the folder it is in;
 * - a file is cut into chunks, each an AES-256-GCM box under a key made
 *   for that file alone, with the chunk's position and an end mark in the
 *   nonce (the STREAM construction), so chunks cannot be dropped, cut off,
 *   reordered or moved between files.
 *
 * The layout, every label and the test vectors are in
 * `docs/architecture/vault-drives.md`. Change neither without a new
 * format number: stored vaults must keep opening.
 */
import {
	CONTEXT,
	NONCE_LEN,
	X25519_LEN,
	VaultError,
	concat,
	equal,
	formatOfKemPublic,
	hkdf,
	mlkemFor,
	open,
	seal,
	sha256,
	systemRng,
	utf8,
	uuidBytes,
	verifySignature,
	type Rng,
	type UnlockedVault
} from './vaultCrypto';
import { sha3_256 } from '@noble/hashes/sha3.js';

export const DRIVE_FORMAT = 1;

/** Plain bytes per chunk of a file. */
export const CHUNK_SIZE = 1024 * 1024;
const MIN_CHUNK_SIZE = 64 * 1024;
const MAX_CHUNK_SIZE = 8 * 1024 * 1024;

const KEY_LEN = 32;
const TAG_LEN = 16;
const BOX_LEN = NONCE_LEN + KEY_LEN + TAG_LEN;

/** Size of a wrapped vault key for a receiver whose key set has this format. */
export function keyWrapLen(recipientFormat: number): number {
	return 1 + X25519_LEN + mlkemFor(recipientFormat).cipherTextLen + BOX_LEN;
}

const FILE_MAGIC = utf8.encode('OXNV');
const NONCE_PREFIX_LEN = 7;
/** Magic, format, key version, vault id, file id, chunk size, nonce prefix. */
const FILE_HEADER_PUBLIC_LEN = 4 + 1 + 4 + 16 + 16 + 4 + NONCE_PREFIX_LEN;
export const FILE_HEADER_LEN = FILE_HEADER_PUBLIC_LEN + BOX_LEN;

/** The label of X-Wing's combiner (draft-connolly-cfrg-xwing-kem): `\.//^\`. */
const XWING_LABEL = new Uint8Array([0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c]);

/** Names are padded to a multiple of this, so a box says little about a name's length. */
const META_PAD = 64;
const MAX_NAME_LENGTH = 255;

const ZERO_UUID = '00000000-0000-0000-0000-000000000000';

/** An opened vault: its key and the two keys made from it. Lives in the worker only. */
export interface OpenDrive {
	driveId: string;
	keyVersion: number;
	key: Uint8Array<ArrayBuffer>;
	metaKey: Uint8Array<ArrayBuffer>;
	fileWrapKey: Uint8Array<ArrayBuffer>;
}

export type ItemKind = 'drive' | 'folder' | 'file';
const KIND_BYTE: Record<ItemKind, number> = { drive: 0, folder: 1, file: 2 };

/** Where a name sits. A box opens only at the place it was made for. */
export interface MetaPlace {
	kind: ItemKind;
	itemId: string;
	/** The folder the item is in. Not given for the vault itself. */
	parentId?: string;
}

/** What a person sees of an item, and what the server never does. */
export interface VaultMeta {
	name: string;
	/** Files: the type the browser reported. */
	type?: string;
	/** Files: plain size in bytes. */
	size?: number;
	/** Files: last change, milliseconds since 1970. */
	modified?: number;
}

/** Who a wrap is from or for: public halves as stored on the server. */
export interface VaultPerson {
	userId: string;
	kemPublic: Uint8Array<ArrayBuffer>;
	sigPublic: Uint8Array<ArrayBuffer>;
}

export interface DriveKeyWrap {
	wrap: Uint8Array<ArrayBuffer>;
	signature: Uint8Array<ArrayBuffer>;
}

function u32(n: number): Uint8Array<ArrayBuffer> {
	const out = new Uint8Array(4);
	new DataView(out.buffer).setUint32(0, n, false);
	return out;
}

/** A vault key and the two keys made from it. */
export async function driveFromKey(
	key: Uint8Array<ArrayBuffer>,
	driveId: string,
	keyVersion: number
): Promise<OpenDrive> {
	if (key.length !== KEY_LEN) throw new VaultError('tampered', 'vault key size');
	const zero = new Uint8Array(32);
	return {
		driveId,
		keyVersion,
		key,
		metaKey: await hkdf(key, zero, 'drive/meta'),
		fileWrapKey: await hkdf(key, zero, 'drive/file-key-wrap')
	};
}

export function forgetDrive(drive: OpenDrive): void {
	drive.key.fill(0);
	drive.metaKey.fill(0);
	drive.fileWrapKey.fill(0);
}

// ── the vault key, from one person to another ───────────────────────────

function wrapAad(
	driveId: string,
	keyVersion: number,
	recipientId: string,
	senderId: string
): Uint8Array<ArrayBuffer> {
	return concat(
		utf8.encode(`${CONTEXT}drive-key|`),
		uuidBytes(driveId),
		u32(keyVersion),
		uuidBytes(recipientId),
		uuidBytes(senderId)
	);
}

async function wrapSignedMessage(
	driveId: string,
	keyVersion: number,
	recipientId: string,
	senderId: string,
	wrap: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer>> {
	return concat(
		utf8.encode(`${CONTEXT}drive-key-wrap-sig`),
		new Uint8Array([0]),
		uuidBytes(driveId),
		u32(keyVersion),
		uuidBytes(recipientId),
		uuidBytes(senderId),
		await sha256(wrap)
	);
}

/** X-Wing's combiner, then one more step to a key for this purpose only. */
async function kemKey(
	mlkemShared: Uint8Array,
	x25519Shared: Uint8Array,
	ephemeralPublic: Uint8Array,
	recipientX25519Public: Uint8Array
): Promise<Uint8Array<ArrayBuffer>> {
	const combined = new Uint8Array(
		sha3_256(concat(mlkemShared, x25519Shared, ephemeralPublic, recipientX25519Public, XWING_LABEL))
	);
	const key = await hkdf(combined, new Uint8Array(32), 'drive-key-wrap');
	combined.fill(0);
	return key;
}

async function x25519Public(raw: Uint8Array<ArrayBuffer>): Promise<CryptoKey> {
	try {
		return await crypto.subtle.importKey('raw', raw, { name: 'X25519' }, false, []);
	} catch (e) {
		throw new VaultError('browser_unsupported', `X25519: ${String(e)}`);
	}
}

async function x25519(privateKey: CryptoKey, publicRaw: Uint8Array<ArrayBuffer>) {
	const bits = await crypto.subtle.deriveBits(
		{ name: 'X25519', public: await x25519Public(publicRaw) },
		privateKey,
		256
	);
	return new Uint8Array(bits);
}

/** PKCS#8 wrapper around a raw X25519 private key (RFC 8410). */
const PKCS8_X25519 = new Uint8Array([
	0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20
]);

/**
 * Wraps a vault key to one person, signed by the sender. The receiver
 * needs their private halves to open it; the server has neither.
 */
export async function wrapDriveKey(opts: {
	sender: UnlockedVault;
	recipient: { userId: string; kemPublic: Uint8Array<ArrayBuffer> };
	drive: OpenDrive;
	rng?: Rng;
}): Promise<DriveKeyWrap> {
	const rng = opts.rng ?? systemRng;
	const { sender, recipient, drive } = opts;
	const recipientFormat = formatOfKemPublic(recipient.kemPublic);
	const recipientX = recipient.kemPublic.slice(0, X25519_LEN);
	const recipientM = recipient.kemPublic.slice(X25519_LEN);

	const ephemeralRaw = rng(X25519_LEN);
	let ephemeral: CryptoKey;
	try {
		ephemeral = await crypto.subtle.importKey(
			'pkcs8',
			concat(PKCS8_X25519, ephemeralRaw),
			{ name: 'X25519' },
			true,
			['deriveBits']
		);
	} catch (e) {
		throw new VaultError('browser_unsupported', `X25519: ${String(e)}`);
	}
	ephemeralRaw.fill(0);
	const jwk = await crypto.subtle.exportKey('jwk', ephemeral);
	if (!jwk.x) throw new VaultError('browser_unsupported', 'no public half in JWK');
	const ephemeralPublic = Uint8Array.from(atob(jwk.x.replace(/-/g, '+').replace(/_/g, '/')), (c) =>
		c.charCodeAt(0)
	);

	const x25519Shared = await x25519(ephemeral, recipientX);
	const { cipherText, sharedSecret } = mlkemFor(recipientFormat).kem.encapsulate(
		recipientM,
		rng(32)
	);
	const key = await kemKey(sharedSecret, x25519Shared, ephemeralPublic, recipientX);
	x25519Shared.fill(0);
	sharedSecret.fill(0);

	const box = await seal(
		key,
		rng(NONCE_LEN),
		drive.key,
		wrapAad(drive.driveId, drive.keyVersion, recipient.userId, sender.userId)
	);
	key.fill(0);
	const wrap = concat(
		// The receiver's key-set format: it says which ML-KEM the ciphertext is.
		new Uint8Array([recipientFormat]),
		ephemeralPublic,
		new Uint8Array(cipherText),
		box
	);
	const signature = new Uint8Array(
		await crypto.subtle.sign(
			{ name: 'Ed25519' },
			sender.ed25519Private,
			await wrapSignedMessage(
				drive.driveId,
				drive.keyVersion,
				recipient.userId,
				sender.userId,
				wrap
			)
		)
	);
	return { wrap, signature };
}

/** A new vault key, wrapped to the person who makes the vault. */
export async function createDriveKey(opts: {
	owner: UnlockedVault;
	driveId: string;
	rng?: Rng;
}): Promise<{ drive: OpenDrive } & DriveKeyWrap> {
	const rng = opts.rng ?? systemRng;
	const drive = await driveFromKey(rng(KEY_LEN), opts.driveId, 1);
	const wrapped = await wrapDriveKey({
		sender: opts.owner,
		recipient: { userId: opts.owner.userId, kemPublic: opts.owner.kemPublic },
		drive,
		rng
	});
	return { drive, ...wrapped };
}

/**
 * Opens a wrapped vault key. The signature is checked first: a wrap that
 * `sender` did not make for this vault, this version and this person is
 * refused before any key is touched.
 */
export async function openDriveKey(opts: {
	recipient: UnlockedVault;
	sender: { userId: string; sigPublic: Uint8Array<ArrayBuffer> };
	driveId: string;
	keyVersion: number;
	wrap: Uint8Array<ArrayBuffer>;
	signature: Uint8Array<ArrayBuffer>;
}): Promise<OpenDrive> {
	const { recipient, sender, driveId, keyVersion, wrap, signature } = opts;
	// A wrap is made for the key set the receiver has, and for no other.
	if (wrap[0] !== recipient.format) throw new VaultError('unsupported', 'vault key wrap format');
	const mlkem = mlkemFor(recipient.format);
	if (wrap.length !== keyWrapLen(recipient.format) || signature.length !== 64) {
		throw new VaultError('tampered', 'vault key wrap size');
	}
	const signed = await verifySignature(
		sender.sigPublic,
		signature,
		await wrapSignedMessage(driveId, keyVersion, recipient.userId, sender.userId, wrap)
	);
	if (!signed) throw new VaultError('tampered', 'vault key wrap signature');

	const ephemeralPublic = wrap.slice(1, 1 + X25519_LEN);
	const cipherText = wrap.slice(1 + X25519_LEN, 1 + X25519_LEN + mlkem.cipherTextLen);
	const box = wrap.slice(1 + X25519_LEN + mlkem.cipherTextLen);

	const x25519Shared = await x25519(recipient.x25519Private, ephemeralPublic);
	const { secretKey } = mlkem.kem.keygen(recipient.mlkemSeed);
	const mlkemShared = mlkem.kem.decapsulate(cipherText, secretKey);
	secretKey.fill(0);
	const key = await kemKey(
		mlkemShared,
		x25519Shared,
		ephemeralPublic,
		recipient.kemPublic.slice(0, X25519_LEN)
	);
	x25519Shared.fill(0);
	mlkemShared.fill(0);
	const driveKey = await open(
		key,
		box,
		wrapAad(driveId, keyVersion, recipient.userId, sender.userId)
	);
	key.fill(0);
	if (!driveKey) throw new VaultError('tampered', 'vault key wrap');
	return driveFromKey(driveKey, driveId, keyVersion);
}

// ── names and details ───────────────────────────────────────────────────

function metaAad(drive: OpenDrive, place: MetaPlace): Uint8Array<ArrayBuffer> {
	return concat(
		utf8.encode(`${CONTEXT}meta|`),
		uuidBytes(drive.driveId),
		uuidBytes(place.itemId),
		uuidBytes(place.parentId ?? ZERO_UUID),
		new Uint8Array([KIND_BYTE[place.kind]]),
		u32(drive.keyVersion)
	);
}

/** A name a person may give: something, no path, not too long. */
export function isValidName(name: string): boolean {
	return (
		name.length > 0 &&
		name.length <= MAX_NAME_LENGTH &&
		name.trim() === name &&
		name !== '.' &&
		name !== '..' &&
		// eslint-disable-next-line no-control-regex
		!/[/\\\u0000-\u001f]/.test(name)
	);
}

export async function sealMeta(
	drive: OpenDrive,
	place: MetaPlace,
	meta: VaultMeta,
	rng: Rng = systemRng
): Promise<Uint8Array<ArrayBuffer>> {
	if (!isValidName(meta.name)) throw new VaultError('invalid_name');
	const fields: Record<string, string | number> = { n: meta.name.normalize('NFC') };
	if (meta.type !== undefined) fields.t = meta.type;
	if (meta.size !== undefined) fields.s = meta.size;
	if (meta.modified !== undefined) fields.m = meta.modified;
	const json = utf8.encode(JSON.stringify(fields));
	const padded = new Uint8Array(Math.ceil(json.length / META_PAD) * META_PAD).fill(0x20);
	padded.set(json);
	const box = await seal(drive.metaKey, rng(NONCE_LEN), padded, metaAad(drive, place));
	return concat(new Uint8Array([DRIVE_FORMAT]), box);
}

/** `null` when the box was not made for this place under this vault's key. */
export async function openMeta(
	drive: OpenDrive,
	place: MetaPlace,
	encMeta: Uint8Array<ArrayBuffer>
): Promise<VaultMeta | null> {
	if (encMeta.length < 1 + NONCE_LEN + TAG_LEN || encMeta[0] !== DRIVE_FORMAT) return null;
	const plain = await open(drive.metaKey, encMeta.slice(1), metaAad(drive, place));
	if (!plain) return null;
	let fields: unknown;
	try {
		fields = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(plain));
	} catch {
		return null;
	}
	if (typeof fields !== 'object' || fields === null) return null;
	const { n, t, s, m } = fields as Record<string, unknown>;
	if (typeof n !== 'string' || !isValidName(n)) return null;
	const meta: VaultMeta = { name: n };
	if (typeof t === 'string') meta.type = t;
	if (typeof s === 'number' && Number.isSafeInteger(s) && s >= 0) meta.size = s;
	if (typeof m === 'number' && Number.isFinite(m)) meta.modified = m;
	return meta;
}

// ── files ───────────────────────────────────────────────────────────────

function fileKeyAad(headerPublic: Uint8Array<ArrayBuffer>): Uint8Array<ArrayBuffer> {
	return concat(utf8.encode(`${CONTEXT}file-key|`), headerPublic);
}

function chunkNonce(
	prefix: Uint8Array<ArrayBuffer>,
	index: number,
	last: boolean
): Uint8Array<ArrayBuffer> {
	return concat(prefix, u32(index), new Uint8Array([last ? 1 : 0]));
}

async function contentKey(raw: Uint8Array<ArrayBuffer>, usage: 'encrypt' | 'decrypt') {
	return crypto.subtle.importKey('raw', raw, 'AES-GCM', false, [usage]);
}

/** Chunks of a file of `size` plain bytes: at least one, so an empty file still has an end mark. */
function chunkCount(size: number, chunkSize: number): number {
	return Math.max(1, Math.ceil(size / chunkSize));
}

/** Bytes a file of `size` plain bytes takes once encrypted. */
export function encryptedSize(size: number, chunkSize = CHUNK_SIZE): number {
	return FILE_HEADER_LEN + size + chunkCount(size, chunkSize) * TAG_LEN;
}

/**
 * Encrypts a file for one place in one vault. Read and written chunk by
 * chunk, so memory stays at about two chunks whatever the size.
 */
export async function encryptFile(opts: {
	drive: OpenDrive;
	fileId: string;
	source: Blob;
	rng?: Rng;
	chunkSize?: number;
	onProgress?: (fraction: number) => void;
}): Promise<Blob> {
	const rng = opts.rng ?? systemRng;
	const { drive, source } = opts;
	const chunkSize = opts.chunkSize ?? CHUNK_SIZE;
	const prefix = rng(NONCE_PREFIX_LEN);
	const headerPublic = concat(
		FILE_MAGIC,
		new Uint8Array([DRIVE_FORMAT]),
		u32(drive.keyVersion),
		uuidBytes(drive.driveId),
		uuidBytes(opts.fileId),
		u32(chunkSize),
		prefix
	);
	const raw = rng(KEY_LEN);
	const wrappedKey = await seal(drive.fileWrapKey, rng(NONCE_LEN), raw, fileKeyAad(headerPublic));
	const key = await contentKey(raw, 'encrypt');
	raw.fill(0);
	const header = concat(headerPublic, wrappedKey);
	const aad = await sha256(header);

	const parts: BlobPart[] = [header];
	const count = chunkCount(source.size, chunkSize);
	for (let i = 0; i < count; i++) {
		const plain = await source.slice(i * chunkSize, (i + 1) * chunkSize).arrayBuffer();
		const sealed = await crypto.subtle.encrypt(
			{
				name: 'AES-GCM',
				iv: chunkNonce(prefix, i, i === count - 1),
				additionalData: aad,
				tagLength: 128
			},
			key,
			plain
		);
		// A Blob per chunk lets the browser keep finished chunks out of memory.
		parts.push(new Blob([sealed]));
		opts.onProgress?.((i + 1) / count);
	}
	return new Blob(parts, { type: 'application/octet-stream' });
}

/**
 * Decrypts a file fetched from one place in one vault. Any chunk that is
 * missing, cut, out of order or from another file fails the whole file:
 * nothing of it is handed back.
 */
export async function decryptFile(opts: {
	drive: OpenDrive;
	fileId: string;
	source: Blob;
	type?: string;
	onProgress?: (fraction: number) => void;
}): Promise<Blob> {
	const { drive, source } = opts;
	if (source.size < FILE_HEADER_LEN + TAG_LEN) throw new VaultError('tampered', 'file too short');
	const header = new Uint8Array(await source.slice(0, FILE_HEADER_LEN).arrayBuffer());
	const headerPublic = header.slice(0, FILE_HEADER_PUBLIC_LEN);
	const view = new DataView(header.buffer);
	if (!equal(header.slice(0, 4), FILE_MAGIC)) throw new VaultError('tampered', 'not a vault file');
	if (header[4] !== DRIVE_FORMAT) throw new VaultError('unsupported', 'file format');
	const chunkSize = view.getUint32(41, false);
	if (
		view.getUint32(5, false) !== drive.keyVersion ||
		!equal(header.slice(9, 25), uuidBytes(drive.driveId)) ||
		!equal(header.slice(25, 41), uuidBytes(opts.fileId)) ||
		chunkSize < MIN_CHUNK_SIZE ||
		chunkSize > MAX_CHUNK_SIZE
	) {
		throw new VaultError('tampered', 'file header');
	}
	const prefix = header.slice(45, 45 + NONCE_PREFIX_LEN);
	const raw = await open(
		drive.fileWrapKey,
		header.slice(FILE_HEADER_PUBLIC_LEN),
		fileKeyAad(headerPublic)
	);
	if (!raw) throw new VaultError('tampered', 'file key');
	const key = await contentKey(raw, 'decrypt');
	raw.fill(0);
	const aad = await sha256(header);

	const body = source.size - FILE_HEADER_LEN;
	const sealedChunk = chunkSize + TAG_LEN;
	const count = Math.ceil(body / sealedChunk);
	const parts: BlobPart[] = [];
	for (let i = 0; i < count; i++) {
		const from = FILE_HEADER_LEN + i * sealedChunk;
		const sealed = await source
			.slice(from, Math.min(from + sealedChunk, source.size))
			.arrayBuffer();
		let plain: ArrayBuffer;
		try {
			plain = await crypto.subtle.decrypt(
				{
					name: 'AES-GCM',
					iv: chunkNonce(prefix, i, i === count - 1),
					additionalData: aad,
					tagLength: 128
				},
				key,
				sealed
			);
		} catch {
			throw new VaultError('tampered', 'file content');
		}
		parts.push(new Blob([plain]));
		opts.onProgress?.((i + 1) / count);
	}
	return new Blob(parts, { type: opts.type ?? 'application/octet-stream' });
}
