import { describe, expect, it } from 'vitest';
import vectors from './testdata/sharing-vectors.json';
import {
	VaultError,
	createVaultKeys,
	fromBase64,
	toBase64,
	type Rng,
	type UnlockedVault
} from './vaultCrypto';
import { driveFromKey } from './vaultDriveCrypto';
import {
	KEY_HISTORY_BOX_LEN,
	checkPersonKeys,
	keyHash,
	openPreviousKey,
	sealPreviousKey,
	securityNumber,
	signPin,
	verifyPin,
	type PersonKeys
} from './vaultSharingCrypto';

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

async function codeOf(p: Promise<unknown>): Promise<string> {
	try {
		await p;
	} catch (e) {
		if (e instanceof VaultError) return e.code;
		throw e;
	}
	return 'no error';
}

const ALICE = '6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b';
const BOB = '0b0b0b0b-1c1c-4d2d-8e3e-4f4f4f4f4f4f';
// Stretching a passphrase takes seconds by design: one key set each.
const alice = createVaultKeys({ userId: ALICE, passphrase: 'alice has a long passphrase' });
const bob = createVaultKeys({ userId: BOB, passphrase: 'bob has a long passphrase too' });

function publicOf(userId: string, made: Awaited<typeof alice>): PersonKeys {
	return {
		userId,
		format: made.request.format,
		kemPublic: fromBase64(made.request.kem_public),
		sigPublic: fromBase64(made.request.sig_public),
		keyProof: fromBase64(made.request.key_proof)
	};
}

const vectorPerson = (): PersonKeys => ({
	userId: vectors.subject_id,
	format: vectors.format,
	kemPublic: fromBase64(vectors.kem_public),
	sigPublic: fromBase64(vectors.sig_public),
	keyProof: new Uint8Array(0)
});

const previousDrive = () =>
	driveFromKey(fromBase64(vectors.previous_key), vectors.drive_id, vectors.previous_version);
const nextDrive = () =>
	driveFromKey(fromBase64(vectors.next_key), vectors.drive_id, vectors.previous_version + 1);

describe('against vectors from another implementation', () => {
	// scripts/gen-vault-sharing-vectors.py does the same with Python's
	// hashlib and OpenSSL. Two people's browsers must agree on these to
	// the byte, or their security numbers never match.
	it('makes the same key hash and security number', async () => {
		const hash = await keyHash(vectorPerson());
		expect(toBase64(hash)).toBe(vectors.key_hash);
		expect(await securityNumber(hash)).toBe(vectors.security_number);
	});

	it('accepts a key record signed there, for that owner and subject only', async () => {
		const owner = {
			userId: vectors.owner_id,
			sigPublic: fromBase64(vectors.owner_sig_public)
		} as UnlockedVault;
		const hash = fromBase64(vectors.key_hash);
		const signature = fromBase64(vectors.pin_signature);
		expect(await verifyPin(owner, vectors.subject_id, hash, signature)).toBe(true);
		expect(await verifyPin(owner, vectors.owner_id, hash, signature)).toBe(false);
		expect(
			await verifyPin({ ...owner, userId: vectors.subject_id }, vectors.subject_id, hash, signature)
		).toBe(false);
		const other = hash.slice();
		other[0] ^= 1;
		expect(await verifyPin(owner, vectors.subject_id, other, signature)).toBe(false);
	});

	it('seals the replaced key into the same bytes, and opens them', async () => {
		const box = await sealPreviousKey(await nextDrive(), await previousDrive(), fixedRng());
		expect(box.length).toBe(KEY_HISTORY_BOX_LEN);
		expect(toBase64(box)).toBe(vectors.key_history_box);
		const opened = await openPreviousKey(await nextDrive(), fromBase64(vectors.key_history_box));
		expect(toBase64(opened.key)).toBe(vectors.previous_key);
		expect(opened.keyVersion).toBe(vectors.previous_version);
	});
});

describe('a person’s public keys', () => {
	it('accepts a real key set and refuses one whose halves were swapped', async () => {
		const a = publicOf(ALICE, await alice);
		const b = publicOf(BOB, await bob);
		await checkPersonKeys(a);
		// The server's simplest move: keep the signing key, swap in an
		// encryption key it holds the other half of.
		expect(await codeOf(checkPersonKeys({ ...a, kemPublic: b.kemPublic }))).toBe('tampered');
		// A whole key set under another person's id.
		expect(await codeOf(checkPersonKeys({ ...b, userId: ALICE }))).toBe('tampered');
		expect(await codeOf(checkPersonKeys({ ...a, format: 1 }))).toBe('tampered');
		expect(await codeOf(checkPersonKeys({ ...a, kemPublic: a.kemPublic.slice(0, 40) }))).toBe(
			'unsupported'
		);
	});

	it('gives another hash and number for any other key or person', async () => {
		const a = publicOf(ALICE, await alice);
		const b = publicOf(BOB, await bob);
		const base = toBase64(await keyHash(a));
		expect(toBase64(await keyHash({ ...a, userId: BOB }))).not.toBe(base);
		expect(toBase64(await keyHash({ ...a, sigPublic: b.sigPublic }))).not.toBe(base);
		expect(toBase64(await keyHash({ ...a, kemPublic: b.kemPublic }))).not.toBe(base);
		expect(await securityNumber(await keyHash(a))).toMatch(/^(\d{5} ){11}\d{5}$/);
	});

	it('signs a record only its own key set accepts', async () => {
		const a = (await alice).unlocked;
		const b = (await bob).unlocked;
		const hash = await keyHash(publicOf(BOB, await bob));
		const signature = await signPin(a, BOB, hash);
		expect(await verifyPin(a, BOB, hash, signature)).toBe(true);
		// The same record offered to Bob as his own note about himself.
		expect(await verifyPin(b, BOB, hash, signature)).toBe(false);
		expect(await verifyPin(a, BOB, hash, signature.slice(0, 63))).toBe(false);
	});
});

describe('key history', () => {
	it('opens only under the next key, for this vault and this step', async () => {
		const box = fromBase64(vectors.key_history_box);
		const next = await nextDrive();
		// The key that was replaced does not open its own box.
		const stale = await driveFromKey(
			fromBase64(vectors.previous_key),
			vectors.drive_id,
			vectors.previous_version + 1
		);
		expect(await codeOf(openPreviousKey(stale, box))).toBe('tampered');
		// The same box offered as another step, or in another vault.
		expect(await codeOf(openPreviousKey({ ...next, keyVersion: next.keyVersion + 1 }, box))).toBe(
			'tampered'
		);
		expect(
			await codeOf(
				openPreviousKey({ ...next, driveId: '11111111-2222-4333-8444-555555555555' }, box)
			)
		).toBe('tampered');
		const flipped = box.slice();
		flipped[20] ^= 1;
		expect(await codeOf(openPreviousKey(next, flipped))).toBe('tampered');
		expect(await codeOf(openPreviousKey(next, box.slice(0, 60)))).toBe('tampered');
		const newer = box.slice();
		newer[0] = 2;
		expect(await codeOf(openPreviousKey(next, newer))).toBe('unsupported');
	});

	it('refuses to seal a key that is not the one just before', async () => {
		const next = await nextDrive();
		const previous = await previousDrive();
		expect(await codeOf(sealPreviousKey(next, { ...previous, keyVersion: 1 }))).toBe('failed');
		expect(
			await codeOf(
				sealPreviousKey(next, { ...previous, driveId: '11111111-2222-4333-8444-555555555555' })
			)
		).toBe('failed');
	});
});
