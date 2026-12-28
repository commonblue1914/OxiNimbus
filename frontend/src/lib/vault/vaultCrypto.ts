/**
 * Vault keys, format 1: everything the browser does to make, wrap and
 * open a person's key set for end-to-end encrypted drives.
 *
 * The server stores what this module produces and can open none of it.
 * Nothing here talks to the network, and nothing here is specific to a
 * worker: `vaultWorker.ts` runs it off the page's thread and keeps the
 * unlocked keys there; the tests run it directly against fixed vectors.
 *
 * Only published building blocks, each from the platform or an MIT
 * library: AES-256-GCM, HKDF-SHA-256, Ed25519 and X25519 (WebCrypto),
 * Argon2id (`@noble/hashes`), ML-KEM-1024 (`@noble/post-quantum`) and the
 * BIP-39 word list (`@scure/bip39`). The layout, every label and the test
 * vectors are in `docs/architecture/vault-keys.md`. Change neither
 * without a new format number: stored key sets must keep opening.
 */
import { VaultError } from './vaultErrors';
import { argon2idAsync } from '@noble/hashes/argon2.js';
import { ml_kem1024, ml_kem768 } from '@noble/post-quantum/ml-kem.js';
import { entropyToMnemonic, mnemonicToEntropy } from '@scure/bip39';
import { wordlist } from '@scure/bip39/wordlists/english.js';

/**
 * The key set a browser makes today: X25519 with ML-KEM-1024, the level
 * of the CNSA 2.0 suite.
 */
export const VAULT_FORMAT = 2;
/** The first layout, X25519 with ML-KEM-768. Still opened, never made. */
export const VAULT_FORMAT_MLKEM768 = 1;

/** The ML-KEM a key-set format uses, with its sizes. */
export function mlkemFor(format: number) {
	if (format === VAULT_FORMAT) {
		return { kem: ml_kem1024, publicLen: 1568, cipherTextLen: 1568 };
	}
	if (format === VAULT_FORMAT_MLKEM768) {
		return { kem: ml_kem768, publicLen: 1184, cipherTextLen: 1088 };
	}
	throw new VaultError('unsupported', 'format');
}

/** Which format a public half for receiving keys belongs to, by its size. */
export function formatOfKemPublic(kemPublic: Uint8Array): number {
	for (const format of [VAULT_FORMAT, VAULT_FORMAT_MLKEM768]) {
		if (kemPublic.length === X25519_LEN + mlkemFor(format).publicLen) return format;
	}
	throw new VaultError('tampered', 'public key size');
}

/** Prefix of every label, so no key or box can be mistaken for another product's or version's. */
export const CONTEXT = 'oxinimbus/vault/v1/';

/**
 * Argon2id for a passphrase: RFC 9106's second recommended setting. The
 * server refuses a wrap stretched with less.
 */
export const PASSPHRASE_KDF = Object.freeze({
	name: 'argon2id' as const,
	memory_kib: 64 * 1024,
	iterations: 3,
	parallelism: 4
});

/** Shortest passphrase the app accepts. Length is what stretching cannot make up for. */
export const MIN_PASSPHRASE_LENGTH = 12;

export const RECOVERY_WORDS = 24;

const MASTER_LEN = 32;
export const NONCE_LEN = 12;
export const X25519_LEN = 32;
const MLKEM_SEED_LEN = 64;
const ED25519_LEN = 32;
const PRIVATE_BUNDLE_VERSION = 1;
const PRIVATE_BUNDLE_LEN = 1 + X25519_LEN + MLKEM_SEED_LEN + ED25519_LEN;

/** PKCS#8 wrappers around a raw 32-byte private key (RFC 8410). */
const PKCS8_X25519 = hex('302e020100300506032b656e04220420');
const PKCS8_ED25519 = hex('302e020100300506032b657004220420');

export { VaultError, type VaultErrorCode } from './vaultErrors';

/** Source of random bytes. The tests pass a fixed one to get fixed vectors. */
export type Rng = (length: number) => Uint8Array<ArrayBuffer>;

export const systemRng: Rng = (length) => crypto.getRandomValues(new Uint8Array(length));

export type WrapMethod = 'passphrase' | 'recovery';

export interface VaultKdf {
	name: string;
	memory_kib?: number | null;
	iterations?: number | null;
	parallelism?: number | null;
}

/** One wrapped copy of the master key, as it goes to the server. */
export interface VaultKeyWrapInput {
	kdf: VaultKdf;
	salt: string;
	wrapped_master: string;
}

export interface VaultKeyWrap extends VaultKeyWrapInput {
	method: string;
}

/** A key set as the server returns it (`GET /api/vault/keys`). */
export interface StoredVaultKeys {
	format: number;
	kem_public: string;
	sig_public: string;
	key_proof: string;
	wrapped_private: string;
	wraps: VaultKeyWrap[];
}

/** Body of `POST /api/vault/keys`. */
export interface NewVaultKeys {
	format: number;
	kem_public: string;
	sig_public: string;
	key_proof: string;
	wrapped_private: string;
	verifier: string;
	wraps: { passphrase: VaultKeyWrapInput; recovery: VaultKeyWrapInput };
}

/**
 * An opened key set. Lives in the worker only. `master` and `mlkemSeed`
 * are bytes because they must be wrapped again and expanded; the two
 * WebCrypto keys are imported non-extractable.
 */
export interface UnlockedVault {
	userId: string;
	/** The key set's format: which ML-KEM its receiving key uses. */
	format: number;
	master: Uint8Array<ArrayBuffer>;
	/** Base64. Proves to the server that this browser holds the master key. */
	verifier: string;
	kemPublic: Uint8Array<ArrayBuffer>;
	sigPublic: Uint8Array<ArrayBuffer>;
	x25519Private: CryptoKey;
	ed25519Private: CryptoKey;
	mlkemSeed: Uint8Array<ArrayBuffer>;
}

// ── bytes ───────────────────────────────────────────────────────────────

export const utf8 = new TextEncoder();

function hex(s: string): Uint8Array<ArrayBuffer> {
	const out = new Uint8Array(s.length / 2);
	for (let i = 0; i < out.length; i++) out[i] = parseInt(s.slice(i * 2, i * 2 + 2), 16);
	return out;
}

export function toBase64(bytes: Uint8Array): string {
	let s = '';
	for (const b of bytes) s += String.fromCharCode(b);
	return btoa(s);
}

export function fromBase64(s: string): Uint8Array<ArrayBuffer> {
	let bin: string;
	try {
		bin = atob(s);
	} catch {
		throw new VaultError('tampered', 'not base64');
	}
	const out = new Uint8Array(bin.length);
	for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
	return out;
}

export function concat(...parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
	const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
	let at = 0;
	for (const p of parts) {
		out.set(p, at);
		at += p.length;
	}
	return out;
}

/** The 16 bytes of a UUID. A user id that is not one is a bug, not input. */
export function uuidBytes(userId: string): Uint8Array<ArrayBuffer> {
	const h = userId.replace(/-/g, '').toLowerCase();
	if (!/^[0-9a-f]{32}$/.test(h)) throw new VaultError('unsupported', 'user id is not a UUID');
	return hex(h);
}

// ── primitives ──────────────────────────────────────────────────────────

export async function hkdf(
	ikm: Uint8Array<ArrayBuffer>,
	salt: Uint8Array<ArrayBuffer>,
	label: string
): Promise<Uint8Array<ArrayBuffer>> {
	const key = await crypto.subtle.importKey('raw', ikm, 'HKDF', false, ['deriveBits']);
	const bits = await crypto.subtle.deriveBits(
		{ name: 'HKDF', hash: 'SHA-256', salt, info: utf8.encode(CONTEXT + label) },
		key,
		256
	);
	return new Uint8Array(bits);
}

/** A key derived from the master key for one purpose. */
function subkey(master: Uint8Array<ArrayBuffer>, label: string) {
	return hkdf(master, new Uint8Array(32), label);
}

export async function sha256(data: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> {
	return new Uint8Array(await crypto.subtle.digest('SHA-256', data));
}

/** AES-256-GCM. The box is the nonce followed by ciphertext and tag. */
export async function seal(
	keyBytes: Uint8Array<ArrayBuffer>,
	nonce: Uint8Array<ArrayBuffer>,
	plaintext: Uint8Array<ArrayBuffer>,
	aad: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer>> {
	const key = await crypto.subtle.importKey('raw', keyBytes, 'AES-GCM', false, ['encrypt']);
	const ct = await crypto.subtle.encrypt(
		{ name: 'AES-GCM', iv: nonce, additionalData: aad, tagLength: 128 },
		key,
		plaintext
	);
	return concat(nonce, new Uint8Array(ct));
}

/** `null` when the key, the box or what it is bound to is not the right one. */
export async function open(
	keyBytes: Uint8Array<ArrayBuffer>,
	box: Uint8Array<ArrayBuffer>,
	aad: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer> | null> {
	if (box.length < NONCE_LEN + 16) return null;
	const key = await crypto.subtle.importKey('raw', keyBytes, 'AES-GCM', false, ['decrypt']);
	try {
		const pt = await crypto.subtle.decrypt(
			{ name: 'AES-GCM', iv: box.slice(0, NONCE_LEN), additionalData: aad, tagLength: 128 },
			key,
			box.slice(NONCE_LEN)
		);
		return new Uint8Array(pt);
	} catch {
		return null;
	}
}

// ── what each box is bound to ───────────────────────────────────────────

/**
 * A wrap opens only as the method it was made for and for the person it
 * was made for: a wrap copied onto another account, or a passphrase wrap
 * filed as the recovery one, does not open.
 */
function wrapAad(method: WrapMethod, userId: string): Uint8Array<ArrayBuffer> {
	return concat(utf8.encode(`${CONTEXT}wrap|${method}|`), uuidBytes(userId));
}

/**
 * The private halves open only beside the public halves they were stored
 * with, so a server that swaps a public key breaks the owner's unlock
 * instead of going unnoticed.
 */
async function privateAad(
	userId: string,
	kemPublic: Uint8Array<ArrayBuffer>,
	sigPublic: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer>> {
	return concat(
		utf8.encode(`${CONTEXT}private|`),
		uuidBytes(userId),
		await sha256(concat(kemPublic, sigPublic))
	);
}

/** What the signing key signs to say "these public halves are mine". */
function keyProofMessage(
	format: number,
	userId: string,
	kemPublic: Uint8Array<ArrayBuffer>,
	sigPublic: Uint8Array<ArrayBuffer>
): Uint8Array<ArrayBuffer> {
	return concat(
		utf8.encode(`${CONTEXT}key-proof`),
		new Uint8Array([0]),
		uuidBytes(userId),
		new Uint8Array([format >> 8, format & 0xff]),
		kemPublic,
		sigPublic
	);
}

/**
 * Whether `keyProof` is the signature of `sigPublic`'s owner over these
 * public halves, for this person. It ties the receiving key to the signing
 * key, so a server cannot pair one person's signing key with a receiving
 * key of its own. It does not say the pair belongs to the person: that is
 * what comparing security numbers is for (`vaultSharingCrypto.ts`).
 */
export async function verifyKeyProof(person: {
	userId: string;
	format: number;
	kemPublic: Uint8Array<ArrayBuffer>;
	sigPublic: Uint8Array<ArrayBuffer>;
	keyProof: Uint8Array<ArrayBuffer>;
}): Promise<boolean> {
	if (person.sigPublic.length !== ED25519_LEN || person.keyProof.length !== 64) return false;
	return verifySignature(
		person.sigPublic,
		person.keyProof,
		keyProofMessage(person.format, person.userId, person.kemPublic, person.sigPublic)
	);
}

// ── secrets to wrapping keys ────────────────────────────────────────────

/**
 * NFKC, so the same passphrase typed on another keyboard or system gives
 * the same bytes. Nothing is trimmed: a space is a character.
 */
export function normalizePassphrase(passphrase: string): string {
	return passphrase.normalize('NFKC');
}

async function passphraseKey(
	passphrase: string,
	salt: Uint8Array<ArrayBuffer>,
	kdf: VaultKdf,
	onProgress?: (fraction: number) => void
): Promise<Uint8Array<ArrayBuffer>> {
	if (
		kdf.name !== 'argon2id' ||
		!kdf.memory_kib ||
		!kdf.iterations ||
		!kdf.parallelism ||
		// A stored wrap must not be able to ask this browser for more than
		// it can give. 1 GiB is far above anything this app writes.
		kdf.memory_kib > 1024 * 1024 ||
		kdf.iterations > 64 ||
		kdf.parallelism > 16
	) {
		throw new VaultError('unsupported', 'passphrase stretching');
	}
	return argon2idAsync(utf8.encode(normalizePassphrase(passphrase)), salt, {
		m: kdf.memory_kib,
		t: kdf.iterations,
		p: kdf.parallelism,
		dkLen: 32,
		maxmem: kdf.memory_kib * 1024 + 1024,
		onProgress
	});
}

function recoveryKey(entropy: Uint8Array<ArrayBuffer>, salt: Uint8Array<ArrayBuffer>) {
	return hkdf(entropy, salt, 'recovery-kek');
}

/** The 24 words for 32 random bytes (BIP-39, English list, with its check word). */
export function recoveryPhraseFromEntropy(entropy: Uint8Array): string {
	if (entropy.length !== 32) throw new VaultError('unsupported', 'recovery entropy');
	return entropyToMnemonic(entropy, wordlist);
}

/**
 * Words back to bytes. Forgiving about case and spacing, since the
 * phrase is typed from paper; strict about the words and the check word.
 */
export function entropyFromRecoveryPhrase(phrase: string): Uint8Array<ArrayBuffer> {
	const words = phrase.normalize('NFKD').toLowerCase().trim().split(/\s+/).filter(Boolean);
	if (words.length !== RECOVERY_WORDS) throw new VaultError('invalid_phrase');
	try {
		return mnemonicToEntropy(words.join(' '), wordlist);
	} catch {
		throw new VaultError('invalid_phrase');
	}
}

export function isRecoveryWord(word: string): boolean {
	return wordlist.includes(word.trim().toLowerCase());
}

// ── key pairs ───────────────────────────────────────────────────────────

async function importPrivate(
	algorithm: 'X25519' | 'Ed25519',
	raw: Uint8Array<ArrayBuffer>,
	extractable: boolean
): Promise<CryptoKey> {
	const prefix = algorithm === 'X25519' ? PKCS8_X25519 : PKCS8_ED25519;
	const usages: KeyUsage[] = algorithm === 'X25519' ? ['deriveBits'] : ['sign'];
	try {
		return await crypto.subtle.importKey(
			'pkcs8',
			concat(prefix, raw),
			{ name: algorithm },
			extractable,
			usages
		);
	} catch (e) {
		throw new VaultError('browser_unsupported', `${algorithm}: ${String(e)}`);
	}
}

/** The public half of a private key, read from its JWK. Setup only: needs an extractable key. */
async function publicOf(key: CryptoKey): Promise<Uint8Array<ArrayBuffer>> {
	const jwk = await crypto.subtle.exportKey('jwk', key);
	if (!jwk.x) throw new VaultError('browser_unsupported', 'no public half in JWK');
	return fromBase64(jwk.x.replace(/-/g, '+').replace(/_/g, '/'));
}

export async function verifySignature(
	sigPublic: Uint8Array<ArrayBuffer>,
	signature: Uint8Array<ArrayBuffer>,
	message: Uint8Array<ArrayBuffer>
): Promise<boolean> {
	let key: CryptoKey;
	try {
		key = await crypto.subtle.importKey('raw', sigPublic, { name: 'Ed25519' }, false, ['verify']);
	} catch (e) {
		throw new VaultError('browser_unsupported', `Ed25519: ${String(e)}`);
	}
	return crypto.subtle.verify({ name: 'Ed25519' }, key, signature, message);
}

// ── wraps ───────────────────────────────────────────────────────────────

async function makePassphraseWrap(
	master: Uint8Array<ArrayBuffer>,
	userId: string,
	passphrase: string,
	rng: Rng,
	onProgress?: (fraction: number) => void
): Promise<VaultKeyWrapInput> {
	if (normalizePassphrase(passphrase).length < MIN_PASSPHRASE_LENGTH) {
		throw new VaultError('weak_passphrase');
	}
	const salt = rng(16);
	const key = await passphraseKey(passphrase, salt, PASSPHRASE_KDF, onProgress);
	const box = await seal(key, rng(NONCE_LEN), master, wrapAad('passphrase', userId));
	key.fill(0);
	return { kdf: { ...PASSPHRASE_KDF }, salt: toBase64(salt), wrapped_master: toBase64(box) };
}

async function makeRecoveryWrap(
	master: Uint8Array<ArrayBuffer>,
	userId: string,
	rng: Rng
): Promise<{ wrap: VaultKeyWrapInput; recoveryPhrase: string }> {
	const entropy = rng(32);
	const salt = rng(32);
	const key = await recoveryKey(entropy, salt);
	const box = await seal(key, rng(NONCE_LEN), master, wrapAad('recovery', userId));
	const recoveryPhrase = recoveryPhraseFromEntropy(entropy);
	key.fill(0);
	entropy.fill(0);
	return {
		wrap: { kdf: { name: 'hkdf-sha256' }, salt: toBase64(salt), wrapped_master: toBase64(box) },
		recoveryPhrase
	};
}

// ── the three things a person does ──────────────────────────────────────

export interface CreatedVaultKeys {
	/** For `POST /api/vault/keys`. Holds nothing the server can open. */
	request: NewVaultKeys;
	/** Shown once, for the person to write down or print. */
	recoveryPhrase: string;
	unlocked: UnlockedVault;
}

/** Makes a person's first key set. */
export async function createVaultKeys(opts: {
	userId: string;
	passphrase: string;
	rng?: Rng;
	onProgress?: (fraction: number) => void;
}): Promise<CreatedVaultKeys> {
	const rng = opts.rng ?? systemRng;
	const { userId } = opts;
	uuidBytes(userId);
	if (normalizePassphrase(opts.passphrase).length < MIN_PASSPHRASE_LENGTH) {
		throw new VaultError('weak_passphrase');
	}

	const master = rng(MASTER_LEN);
	const xRaw = rng(X25519_LEN);
	const mlkemSeed = rng(MLKEM_SEED_LEN);
	const edRaw = rng(ED25519_LEN);

	const xPublic = await publicOf(await importPrivate('X25519', xRaw, true));
	const edExtractable = await importPrivate('Ed25519', edRaw, true);
	const sigPublic = await publicOf(edExtractable);
	const mlkemPublic = new Uint8Array(mlkemFor(VAULT_FORMAT).kem.keygen(mlkemSeed).publicKey);
	const kemPublic = concat(xPublic, mlkemPublic);

	const ed25519Private = await importPrivate('Ed25519', edRaw, false);
	const x25519Private = await importPrivate('X25519', xRaw, false);
	const keyProof = new Uint8Array(
		await crypto.subtle.sign(
			{ name: 'Ed25519' },
			ed25519Private,
			keyProofMessage(VAULT_FORMAT, userId, kemPublic, sigPublic)
		)
	);

	const bundle = concat(new Uint8Array([PRIVATE_BUNDLE_VERSION]), xRaw, mlkemSeed, edRaw);
	const wrappedPrivate = await seal(
		await subkey(master, 'private-wrap'),
		rng(NONCE_LEN),
		bundle,
		await privateAad(userId, kemPublic, sigPublic)
	);
	bundle.fill(0);
	xRaw.fill(0);
	edRaw.fill(0);

	const verifier = toBase64(await subkey(master, 'verifier'));
	const passphrase = await makePassphraseWrap(
		master,
		userId,
		opts.passphrase,
		rng,
		opts.onProgress
	);
	const recovery = await makeRecoveryWrap(master, userId, rng);

	return {
		request: {
			format: VAULT_FORMAT,
			kem_public: toBase64(kemPublic),
			sig_public: toBase64(sigPublic),
			key_proof: toBase64(keyProof),
			wrapped_private: toBase64(wrappedPrivate),
			verifier,
			wraps: { passphrase, recovery: recovery.wrap }
		},
		recoveryPhrase: recovery.recoveryPhrase,
		unlocked: {
			userId,
			format: VAULT_FORMAT,
			master,
			verifier,
			kemPublic,
			sigPublic,
			x25519Private,
			ed25519Private,
			mlkemSeed
		}
	};
}

export type UnlockSecret = { passphrase: string } | { recoveryPhrase: string };

/**
 * Opens a stored key set with a passphrase or a recovery phrase, and
 * checks that every part belongs to the others before trusting any of it.
 */
export async function unlockVaultKeys(opts: {
	userId: string;
	keys: StoredVaultKeys;
	secret: UnlockSecret;
	onProgress?: (fraction: number) => void;
}): Promise<UnlockedVault> {
	const { userId, keys, secret } = opts;
	const mlkem = mlkemFor(keys.format);
	const method: WrapMethod = 'passphrase' in secret ? 'passphrase' : 'recovery';
	const wrap = keys.wraps.find((w) => w.method === method);
	if (!wrap) throw new VaultError('no_such_wrap');

	const kemPublic = fromBase64(keys.kem_public);
	const sigPublic = fromBase64(keys.sig_public);
	if (kemPublic.length !== X25519_LEN + mlkem.publicLen || sigPublic.length !== ED25519_LEN) {
		throw new VaultError('tampered', 'public key size');
	}

	const salt = fromBase64(wrap.salt);
	let wrappingKey: Uint8Array<ArrayBuffer>;
	if ('passphrase' in secret) {
		wrappingKey = await passphraseKey(secret.passphrase, salt, wrap.kdf, opts.onProgress);
	} else {
		if (wrap.kdf.name !== 'hkdf-sha256') throw new VaultError('unsupported', 'recovery kdf');
		const entropy = entropyFromRecoveryPhrase(secret.recoveryPhrase);
		wrappingKey = await recoveryKey(entropy, salt);
		entropy.fill(0);
	}
	const master = await open(wrappingKey, fromBase64(wrap.wrapped_master), wrapAad(method, userId));
	wrappingKey.fill(0);
	if (!master || master.length !== MASTER_LEN) throw new VaultError('wrong_secret');

	// From here on the secret was right, so anything that does not fit
	// was changed after the person stored it.
	const bundle = await open(
		await subkey(master, 'private-wrap'),
		fromBase64(keys.wrapped_private),
		await privateAad(userId, kemPublic, sigPublic)
	);
	if (!bundle || bundle.length !== PRIVATE_BUNDLE_LEN || bundle[0] !== PRIVATE_BUNDLE_VERSION) {
		master.fill(0);
		throw new VaultError('tampered', 'private keys');
	}
	const xRaw = bundle.slice(1, 1 + X25519_LEN);
	const mlkemSeed = bundle.slice(1 + X25519_LEN, 1 + X25519_LEN + MLKEM_SEED_LEN);
	const edRaw = bundle.slice(1 + X25519_LEN + MLKEM_SEED_LEN);
	bundle.fill(0);

	const proofOk = await verifySignature(
		sigPublic,
		fromBase64(keys.key_proof),
		keyProofMessage(keys.format, userId, kemPublic, sigPublic)
	);
	const ed25519Private = await importPrivate('Ed25519', edRaw, false);
	// The private signing key must be the partner of the stored public one.
	const probe = utf8.encode(`${CONTEXT}self-check`);
	const selfSigned = new Uint8Array(
		await crypto.subtle.sign({ name: 'Ed25519' }, ed25519Private, probe)
	);
	const pairOk = await verifySignature(sigPublic, selfSigned, probe);
	const mlkemPublic = new Uint8Array(mlkem.kem.keygen(mlkemSeed).publicKey);
	const mlkemOk = equal(mlkemPublic, kemPublic.slice(X25519_LEN));
	if (!proofOk || !pairOk || !mlkemOk) {
		master.fill(0);
		xRaw.fill(0);
		edRaw.fill(0);
		mlkemSeed.fill(0);
		throw new VaultError('tampered', 'key pairs');
	}
	const x25519Private = await importPrivate('X25519', xRaw, false);
	xRaw.fill(0);
	edRaw.fill(0);

	return {
		userId,
		format: keys.format,
		master,
		verifier: toBase64(await subkey(master, 'verifier')),
		kemPublic,
		sigPublic,
		x25519Private,
		ed25519Private,
		mlkemSeed
	};
}

export function equal(a: Uint8Array, b: Uint8Array): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
	return diff === 0;
}

/** A wrap for a new passphrase, from an opened key set. */
export function newPassphraseWrap(
	unlocked: UnlockedVault,
	passphrase: string,
	opts: { rng?: Rng; onProgress?: (fraction: number) => void } = {}
): Promise<VaultKeyWrapInput> {
	return makePassphraseWrap(
		unlocked.master,
		unlocked.userId,
		passphrase,
		opts.rng ?? systemRng,
		opts.onProgress
	);
}

/** A new recovery phrase and its wrap, from an opened key set. The old phrase stops working once the wrap is stored. */
export function newRecoveryWrap(
	unlocked: UnlockedVault,
	opts: { rng?: Rng } = {}
): Promise<{ wrap: VaultKeyWrapInput; recoveryPhrase: string }> {
	return makeRecoveryWrap(unlocked.master, unlocked.userId, opts.rng ?? systemRng);
}

/** Overwrites what can be overwritten. The two WebCrypto keys go with the worker. */
export function forget(unlocked: UnlockedVault): void {
	unlocked.master.fill(0);
	unlocked.mlkemSeed.fill(0);
}
