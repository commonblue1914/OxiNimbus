import { describe, expect, it } from 'vitest';
import vectors from './testdata/vectors.json';
import format1 from './testdata/keyset-format1.json';
import {
	MIN_PASSPHRASE_LENGTH,
	PASSPHRASE_KDF,
	VaultError,
	createVaultKeys,
	entropyFromRecoveryPhrase,
	fromBase64,
	newPassphraseWrap,
	newRecoveryWrap,
	recoveryPhraseFromEntropy,
	toBase64,
	unlockVaultKeys,
	type CreatedVaultKeys,
	type Rng,
	type StoredVaultKeys
} from './vaultCrypto';

/** The generator's "random" bytes: call k gives (k * 37 + i) mod 256. */
function fixedRng(): Rng {
	let k = 0;
	return (n) => {
		const out = new Uint8Array(n);
		for (let i = 0; i < n; i++) out[i] = (k * 37 + i) & 0xff;
		k++;
		return out;
	};
}

const USER = vectors.user_id;
const OTHER_USER = '0b0b0b0b-1c1c-4d2d-8e3e-4f4f4f4f4f4f';

function stored(created: CreatedVaultKeys): StoredVaultKeys {
	const r = created.request;
	return {
		format: r.format,
		kem_public: r.kem_public,
		sig_public: r.sig_public,
		key_proof: r.key_proof,
		wrapped_private: r.wrapped_private,
		wraps: [
			{ method: 'passphrase', ...r.wraps.passphrase },
			{ method: 'recovery', ...r.wraps.recovery }
		]
	};
}

async function codeOf(p: Promise<unknown>): Promise<string> {
	try {
		await p;
	} catch (e) {
		if (e instanceof VaultError) return e.code;
		throw e;
	}
	return 'no error';
}

function flipByte(b64: string, at: number): string {
	const bytes = fromBase64(b64);
	bytes[at] ^= 0x01;
	return toBase64(bytes);
}

// One key set for the whole file: stretching a passphrase over 64 MiB
// takes seconds, by design.
const createdOnce = createVaultKeys({
	userId: USER,
	passphrase: vectors.passphrase,
	rng: fixedRng()
});

describe('vault keys against vectors from another implementation', () => {
	// scripts/gen-vault-vectors.py builds the same key set with Python's
	// `cryptography` from the same fixed bytes. Equal output is what says
	// the layout in docs/architecture/vault-keys.md is what the app does:
	// labels, bound data, byte order, stretching cost and text folding.
	it('makes the same public keys, verifier, wraps and recovery phrase', async () => {
		const { request, recoveryPhrase } = await createdOnce;
		// Format 2: X25519 with ML-KEM-1024. Everything the vectors hold is
		// the same in both formats; only the ML-KEM half differs.
		expect(request.format).toBe(2);
		expect(fromBase64(request.kem_public).length).toBe(32 + 1568);
		expect(toBase64(fromBase64(request.kem_public).slice(0, 32))).toBe(vectors.x25519_public);
		expect(request.sig_public).toBe(vectors.sig_public);
		expect(request.verifier).toBe(vectors.verifier);
		expect(request.wraps.passphrase).toEqual(vectors.passphrase_wrap);
		expect(request.wraps.recovery).toEqual(vectors.recovery_wrap);
		expect(recoveryPhrase).toBe(vectors.recovery_phrase);
	}, 120_000);

	it('wraps the private halves under the key and nonce the vectors give', async () => {
		const { request } = await createdOnce;
		const box = fromBase64(request.wrapped_private);
		expect(toBase64(box.slice(0, 12))).toBe(vectors.private_nonce);
		const kem = fromBase64(request.kem_public);
		const sig = fromBase64(request.sig_public);
		// Bound data, spelled out here rather than taken from the module.
		const uuid = Uint8Array.from(USER.replace(/-/g, '').match(/../g)!, (h) => parseInt(h, 16));
		const digest = new Uint8Array(
			await crypto.subtle.digest('SHA-256', new Uint8Array([...kem, ...sig]))
		);
		const aad = new Uint8Array([
			...new TextEncoder().encode('oxinimbus/vault/v1/private|'),
			...uuid,
			...digest
		]);
		const key = await crypto.subtle.importKey(
			'raw',
			fromBase64(vectors.private_wrap_key),
			'AES-GCM',
			false,
			['decrypt']
		);
		const bundle = new Uint8Array(
			await crypto.subtle.decrypt(
				{ name: 'AES-GCM', iv: box.slice(0, 12), additionalData: aad },
				key,
				box.slice(12)
			)
		);
		expect(toBase64(bundle)).toBe(vectors.private_bundle);
	}, 120_000);

	it('signs the key proof over format, owner and both public halves', async () => {
		const { request } = await createdOnce;
		const kem = fromBase64(request.kem_public);
		const sig = fromBase64(request.sig_public);
		const uuid = Uint8Array.from(USER.replace(/-/g, '').match(/../g)!, (h) => parseInt(h, 16));
		const message = new Uint8Array([
			...new TextEncoder().encode('oxinimbus/vault/v1/key-proof'),
			0,
			...uuid,
			0,
			2,
			...kem,
			...sig
		]);
		const key = await crypto.subtle.importKey('raw', sig, { name: 'Ed25519' }, false, ['verify']);
		expect(
			await crypto.subtle.verify({ name: 'Ed25519' }, key, fromBase64(request.key_proof), message)
		).toBe(true);
	}, 120_000);

	// The ML-KEM half comes from a library; the runtime's own ML-KEM, where
	// it has one, must expand the same seed to the same public key.
	it('expands the ML-KEM seed as the runtime does', async () => {
		const { request } = await createdOnce;
		const seed = fromBase64(vectors.private_bundle).slice(33, 97);
		// Newer than the DOM typings: the formats and `getPublicKey` are not
		// in them yet.
		const subtle = crypto.subtle as unknown as {
			importKey(
				format: string,
				key: Uint8Array,
				algorithm: { name: string },
				extractable: boolean,
				usages: string[]
			): Promise<CryptoKey>;
			getPublicKey(key: CryptoKey, usages: string[]): Promise<CryptoKey>;
			exportKey(format: string, key: CryptoKey): Promise<ArrayBuffer>;
		};
		let native: CryptoKey;
		try {
			native = await subtle.importKey('raw-seed', seed, { name: 'ML-KEM-1024' }, true, [
				'decapsulateBits'
			]);
		} catch {
			return; // this runtime has no ML-KEM to compare with
		}
		const pub = await subtle.getPublicKey(native, ['encapsulateBits']);
		const raw = new Uint8Array(await subtle.exportKey('raw-public', pub));
		expect(toBase64(raw)).toBe(toBase64(fromBase64(request.kem_public).slice(32)));
	}, 120_000);

	it('agrees with the BIP-39 reference phrases', () => {
		expect(recoveryPhraseFromEntropy(new Uint8Array(32))).toBe(vectors.bip39_known.zeros);
		expect(recoveryPhraseFromEntropy(new Uint8Array(32).fill(0xff))).toBe(vectors.bip39_known.ones);
	});
});

describe('unlocking', () => {
	it('opens with the passphrase and with the recovery phrase, to the same key', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		const byPass = await unlockVaultKeys({
			userId: USER,
			keys,
			secret: { passphrase: vectors.passphrase }
		});
		const byPhrase = await unlockVaultKeys({
			userId: USER,
			keys,
			secret: { recoveryPhrase: created.recoveryPhrase }
		});
		expect(byPass.verifier).toBe(created.request.verifier);
		expect(byPhrase.verifier).toBe(created.request.verifier);
		expect(toBase64(byPass.master)).toBe(toBase64(byPhrase.master));
		// The opened keys are not extractable: a script on the page cannot
		// ask for their bytes.
		expect(byPass.ed25519Private.extractable).toBe(false);
		expect(byPass.x25519Private.extractable).toBe(false);
	}, 120_000);

	// The passphrase is folded with NFKC before stretching, so a ligature
	// or full-width digits typed on another system still open the vault.
	it('treats differently typed forms of the same passphrase alike', async () => {
		const keys = stored(await createdOnce);
		const typedPlain = 'correct horse fine battery 123';
		const unlocked = await unlockVaultKeys({
			userId: USER,
			keys,
			secret: { passphrase: typedPlain }
		});
		expect(unlocked.verifier).toBe(vectors.verifier);
	}, 120_000);

	it('accepts the recovery phrase as typed from paper', async () => {
		const created = await createdOnce;
		const messy = '  ' + created.recoveryPhrase.toUpperCase().replace(/ /g, '   \n') + '\n';
		const unlocked = await unlockVaultKeys({
			userId: USER,
			keys: stored(created),
			secret: { recoveryPhrase: messy }
		});
		expect(unlocked.verifier).toBe(vectors.verifier);
	});

	it('refuses a wrong passphrase and a wrong recovery phrase', async () => {
		const keys = stored(await createdOnce);
		expect(
			await codeOf(
				unlockVaultKeys({ userId: USER, keys, secret: { passphrase: 'not the passphrase!' } })
			)
		).toBe('wrong_secret');
		// A valid phrase, for other bytes.
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: USER,
					keys,
					secret: { recoveryPhrase: vectors.bip39_known.zeros }
				})
			)
		).toBe('wrong_secret');
	}, 120_000);

	it('tells a mistyped recovery phrase from a wrong one', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		const words = created.recoveryPhrase.split(' ');
		// A word that is not on the list.
		const notAWord = ['zzzz', ...words.slice(1)].join(' ');
		// Two words swapped: all on the list, check word no longer fits.
		const swapped = [words[1], words[0], ...words.slice(2)].join(' ');
		const short = words.slice(0, 23).join(' ');
		for (const phrase of [notAWord, swapped, short, '']) {
			if (phrase === swapped && words[0] === words[1]) continue;
			expect(
				await codeOf(unlockVaultKeys({ userId: USER, keys, secret: { recoveryPhrase: phrase } }))
			).toBe('invalid_phrase');
		}
		expect(() => entropyFromRecoveryPhrase(short)).toThrow(VaultError);
	});
});

describe('a stored key set that was changed', () => {
	const pass = { passphrase: vectors.passphrase };

	// A wrap is bound to its owner: copied to another account, it does not
	// open even with the right passphrase.
	it('does not open for another account', async () => {
		const keys = stored(await createdOnce);
		expect(await codeOf(unlockVaultKeys({ userId: OTHER_USER, keys, secret: pass }))).toBe(
			'wrong_secret'
		);
	}, 120_000);

	// A wrap is bound to its method: the recovery wrap filed as the
	// passphrase one must not open, whatever stretching is claimed.
	it('does not open a wrap filed under the other method', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		const crossed: StoredVaultKeys = {
			...keys,
			wraps: [
				{ ...keys.wraps[0], method: 'recovery', kdf: { name: 'hkdf-sha256' } },
				{ ...keys.wraps[1], method: 'passphrase', kdf: { ...PASSPHRASE_KDF } }
			]
		};
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: USER,
					keys: crossed,
					secret: { recoveryPhrase: created.recoveryPhrase }
				})
			)
		).toBe('wrong_secret');
	});

	it('refuses an altered wrap', async () => {
		const keys = stored(await createdOnce);
		for (const at of [0, 20, 59]) {
			const altered: StoredVaultKeys = {
				...keys,
				wraps: [
					{ ...keys.wraps[0], wrapped_master: flipByte(keys.wraps[0].wrapped_master, at) },
					keys.wraps[1]
				]
			};
			expect(await codeOf(unlockVaultKeys({ userId: USER, keys: altered, secret: pass }))).toBe(
				'wrong_secret'
			);
		}
	}, 240_000);

	// The swap a dishonest server would try: keep the wraps, replace a
	// public key with its own. The private halves are bound to the public
	// ones, so the owner's unlock fails loudly instead of carrying on.
	it('refuses a swapped public key, in either half', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		const phrase = { recoveryPhrase: created.recoveryPhrase };
		for (const altered of [
			{ ...keys, kem_public: flipByte(keys.kem_public, 0) },
			{ ...keys, kem_public: flipByte(keys.kem_public, 40) },
			{ ...keys, sig_public: flipByte(keys.sig_public, 5) }
		]) {
			expect(await codeOf(unlockVaultKeys({ userId: USER, keys: altered, secret: phrase }))).toBe(
				'tampered'
			);
		}
	});

	it('refuses altered private halves and an altered key proof', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		const phrase = { recoveryPhrase: created.recoveryPhrase };
		for (const altered of [
			{ ...keys, wrapped_private: flipByte(keys.wrapped_private, 30) },
			{ ...keys, wrapped_private: toBase64(fromBase64(keys.wrapped_private).slice(0, 100)) },
			{ ...keys, key_proof: flipByte(keys.key_proof, 10) }
		]) {
			expect(await codeOf(unlockVaultKeys({ userId: USER, keys: altered, secret: phrase }))).toBe(
				'tampered'
			);
		}
	});

	// Unknown is refused, never read as the nearest known thing.
	it('refuses a format or stretching it does not know', async () => {
		const created = await createdOnce;
		const keys = stored(created);
		expect(
			await codeOf(unlockVaultKeys({ userId: USER, keys: { ...keys, format: 3 }, secret: pass }))
		).toBe('unsupported');
		// A known format with the other format's key is not that format's key set.
		expect(
			await codeOf(unlockVaultKeys({ userId: USER, keys: { ...keys, format: 1 }, secret: pass }))
		).toBe('tampered');
		const scrypt: StoredVaultKeys = {
			...keys,
			wraps: [{ ...keys.wraps[0], kdf: { name: 'scrypt' } }, keys.wraps[1]]
		};
		expect(await codeOf(unlockVaultKeys({ userId: USER, keys: scrypt, secret: pass }))).toBe(
			'unsupported'
		);
		// A stored wrap must not be able to ask the browser for 4 GiB.
		const greedy: StoredVaultKeys = {
			...keys,
			wraps: [
				{ ...keys.wraps[0], kdf: { ...PASSPHRASE_KDF, memory_kib: 4 * 1024 * 1024 } },
				keys.wraps[1]
			]
		};
		expect(await codeOf(unlockVaultKeys({ userId: USER, keys: greedy, secret: pass }))).toBe(
			'unsupported'
		);
		const noRecovery: StoredVaultKeys = { ...keys, wraps: [keys.wraps[0]] };
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: USER,
					keys: noRecovery,
					secret: { recoveryPhrase: created.recoveryPhrase }
				})
			)
		).toBe('no_such_wrap');
	});
});

describe('changing how a key set unlocks', () => {
	it('a new passphrase opens the same key and the old wrap is a different box', async () => {
		const created = await createdOnce;
		const wrap = await newPassphraseWrap(created.unlocked, 'a brand new passphrase');
		expect(wrap.kdf).toEqual({ ...PASSPHRASE_KDF });
		expect(wrap.wrapped_master).not.toBe(created.request.wraps.passphrase.wrapped_master);
		const keys = stored(created);
		const replaced: StoredVaultKeys = {
			...keys,
			wraps: [{ method: 'passphrase', ...wrap }, keys.wraps[1]]
		};
		const unlocked = await unlockVaultKeys({
			userId: USER,
			keys: replaced,
			secret: { passphrase: 'a brand new passphrase' }
		});
		expect(unlocked.verifier).toBe(created.request.verifier);
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: USER,
					keys: replaced,
					secret: { passphrase: vectors.passphrase }
				})
			)
		).toBe('wrong_secret');
	}, 240_000);

	it('a new recovery phrase replaces the old one', async () => {
		const created = await createdOnce;
		const fresh = await newRecoveryWrap(created.unlocked);
		expect(fresh.recoveryPhrase.split(' ')).toHaveLength(24);
		expect(fresh.recoveryPhrase).not.toBe(created.recoveryPhrase);
		const keys = stored(created);
		const replaced: StoredVaultKeys = {
			...keys,
			wraps: [keys.wraps[0], { method: 'recovery', ...fresh.wrap }]
		};
		const unlocked = await unlockVaultKeys({
			userId: USER,
			keys: replaced,
			secret: { recoveryPhrase: fresh.recoveryPhrase }
		});
		expect(unlocked.verifier).toBe(created.request.verifier);
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: USER,
					keys: replaced,
					secret: { recoveryPhrase: created.recoveryPhrase }
				})
			)
		).toBe('wrong_secret');
	});

	it('refuses a short passphrase before doing any work', async () => {
		const created = await createdOnce;
		const short = 'x'.repeat(MIN_PASSPHRASE_LENGTH - 1);
		expect(await codeOf(newPassphraseWrap(created.unlocked, short))).toBe('weak_passphrase');
		expect(await codeOf(createVaultKeys({ userId: USER, passphrase: short }))).toBe(
			'weak_passphrase'
		);
	});
});

describe('key sets are different every time', () => {
	it('two set-ups with the same passphrase share nothing', async () => {
		const a = await createdOnce;
		const b = await createVaultKeys({ userId: USER, passphrase: vectors.passphrase });
		expect(b.request.kem_public).not.toBe(a.request.kem_public);
		expect(b.request.verifier).not.toBe(a.request.verifier);
		expect(b.request.wraps.passphrase.salt).not.toBe(a.request.wraps.passphrase.salt);
		expect(b.recoveryPhrase).not.toBe(a.recoveryPhrase);
	}, 120_000);
});

// Key sets made before format 2 hold an ML-KEM-768 key. The app no longer
// makes them, and must keep opening them: a person who set up a passphrase
// under the first format would otherwise be locked out of their own keys
// by an update. The fixture was written by the code as it was then.
describe('a key set of the first format (ML-KEM-768)', () => {
	const keys = format1.keys as StoredVaultKeys;

	it('still opens with its passphrase and with its recovery phrase', async () => {
		expect(keys.format).toBe(1);
		const byPassphrase = await unlockVaultKeys({
			userId: format1.user_id,
			keys,
			secret: { passphrase: format1.passphrase }
		});
		expect(byPassphrase.format).toBe(1);
		expect(byPassphrase.kemPublic.length).toBe(32 + 1184);
		const byPhrase = await unlockVaultKeys({
			userId: format1.user_id,
			keys,
			secret: { recoveryPhrase: format1.recovery_phrase }
		});
		expect(toBase64(byPhrase.master)).toBe(toBase64(byPassphrase.master));
	}, 120_000);

	it('is not accepted as a key set of the current format', async () => {
		expect(
			await codeOf(
				unlockVaultKeys({
					userId: format1.user_id,
					keys: { ...keys, format: 2 },
					secret: { recoveryPhrase: format1.recovery_phrase }
				})
			)
		).toBe('tampered');
	});
});
