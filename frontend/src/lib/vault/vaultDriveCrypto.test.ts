import { describe, expect, it } from 'vitest';
import vectors from './testdata/drive-vectors.json';
import format1 from './testdata/keyset-format1.json';
import {
	VaultError,
	createVaultKeys,
	fromBase64,
	toBase64,
	unlockVaultKeys,
	type Rng,
	type StoredVaultKeys,
	type UnlockedVault
} from './vaultCrypto';
import {
	CHUNK_SIZE,
	FILE_HEADER_LEN,
	createDriveKey,
	decryptFile,
	driveFromKey,
	encryptFile,
	encryptedSize,
	isValidName,
	keyWrapLen,
	openDriveKey,
	openMeta,
	sealMeta,
	wrapDriveKey,
	type MetaPlace
} from './vaultDriveCrypto';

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

async function sha256Hex(blob: Blob): Promise<string> {
	const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer()));
	return Array.from(digest, (b) => b.toString(16).padStart(2, '0')).join('');
}

function plainFile(size: number): Blob {
	const bytes = new Uint8Array(size);
	for (let i = 0; i < size; i++) bytes[i] = (i * 7 + (i >> 8)) & 0xff;
	return new Blob([bytes]);
}

async function altered(blob: Blob, at: number): Promise<Blob> {
	const bytes = new Uint8Array(await blob.arrayBuffer());
	bytes[at] ^= 0x01;
	return new Blob([bytes]);
}

const DRIVE = vectors.drive_id;
const OTHER_DRIVE = '11111111-2222-4333-8444-555555555555';
const FILE_PLACE: MetaPlace = {
	kind: 'file',
	itemId: vectors.file_id,
	parentId: vectors.folder_id
};

const vectorDrive = () => driveFromKey(fromBase64(vectors.drive_key), DRIVE, vectors.key_version);

const ALICE = '6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b';
const BOB = '0b0b0b0b-1c1c-4d2d-8e3e-4f4f4f4f4f4f';
// Stretching a passphrase takes seconds by design: one key set each.
const alice = createVaultKeys({ userId: ALICE, passphrase: 'alice has a long passphrase' }).then(
	(c) => c.unlocked
);
const bob = createVaultKeys({ userId: BOB, passphrase: 'bob has a long passphrase too' }).then(
	(c) => c.unlocked
);

describe('names and files against vectors from another implementation', () => {
	// scripts/gen-vault-drive-vectors.py does the same with Python's
	// `cryptography` from the same fixed bytes. Equal output is what says
	// the layout in docs/architecture/vault-drives.md is what the app does.
	it('seals a name into the same box', async () => {
		const box = await sealMeta(await vectorDrive(), FILE_PLACE, vectors.meta, fixedRng());
		expect(toBase64(box)).toBe(vectors.enc_meta);
		expect(box.length).toBe(1 + 12 + 128 + 16);
	});

	it("opens the other implementation's box", async () => {
		const meta = await openMeta(await vectorDrive(), FILE_PLACE, fromBase64(vectors.enc_meta));
		expect(meta).toEqual(vectors.meta);
	});

	it('encrypts a file into the same bytes', async () => {
		const sealed = await encryptFile({
			drive: await vectorDrive(),
			fileId: vectors.file_id,
			source: plainFile(vectors.file_size),
			rng: fixedRng(),
			chunkSize: vectors.chunk_size
		});
		expect(sealed.size).toBe(vectors.file_sealed_size);
		expect(sealed.size).toBe(encryptedSize(vectors.file_size, vectors.chunk_size));
		expect(toBase64(new Uint8Array(await sealed.slice(0, FILE_HEADER_LEN).arrayBuffer()))).toBe(
			vectors.file_header
		);
		expect(await sha256Hex(sealed)).toBe(vectors.file_sealed_sha256);

		const plain = await decryptFile({
			drive: await vectorDrive(),
			fileId: vectors.file_id,
			source: sealed
		});
		expect(await sha256Hex(plain)).toBe(vectors.file_plain_sha256);
	});
});

describe('a name opens only where it was made for', () => {
	it('refuses another item, another folder, another kind, another vault and a changed box', async () => {
		const drive = await vectorDrive();
		const box = fromBase64(vectors.enc_meta);
		const places: MetaPlace[] = [
			{ ...FILE_PLACE, itemId: vectors.folder_id },
			// The server moving a file into another folder shows as unreadable.
			{ ...FILE_PLACE, parentId: vectors.file_id },
			{ ...FILE_PLACE, kind: 'folder' },
			{ kind: 'file', itemId: vectors.file_id }
		];
		for (const place of places) expect(await openMeta(drive, place, box)).toBeNull();

		const otherDrive = await driveFromKey(fromBase64(vectors.drive_key), OTHER_DRIVE, 1);
		expect(await openMeta(otherDrive, FILE_PLACE, box)).toBeNull();
		const nextVersion = await driveFromKey(fromBase64(vectors.drive_key), DRIVE, 2);
		expect(await openMeta(nextVersion, FILE_PLACE, box)).toBeNull();

		for (const at of [0, 5, 40, box.length - 1]) {
			const changed = box.slice();
			changed[at] ^= 0x01;
			expect(await openMeta(drive, FILE_PLACE, changed)).toBeNull();
		}
		expect(await openMeta(drive, FILE_PLACE, box.slice(0, 20))).toBeNull();
	});

	it('hides how long a name is, up to the next 64 bytes', async () => {
		const drive = await vectorDrive();
		const place: MetaPlace = { kind: 'folder', itemId: vectors.folder_id, parentId: DRIVE };
		const short = await sealMeta(drive, place, { name: 'a' });
		const longer = await sealMeta(drive, place, { name: 'a much longer folder name' });
		expect(short.length).toBe(longer.length);
		expect((await openMeta(drive, place, longer))?.name).toBe('a much longer folder name');
	});

	it('refuses names that are no names', async () => {
		for (const bad of [
			'',
			'.',
			'..',
			'a/b',
			'a\\b',
			' lead',
			'trail ',
			'x\u0000y',
			'n'.repeat(256)
		]) {
			expect(isValidName(bad), JSON.stringify(bad)).toBe(false);
			expect(
				await codeOf(sealMeta(await vectorDrive(), FILE_PLACE, { name: bad })),
				JSON.stringify(bad)
			).toBe('invalid_name');
		}
		for (const good of ['a', 'Été 2026.pdf', '.env', 'n'.repeat(255)]) {
			expect(isValidName(good), good).toBe(true);
		}
	});
});

describe('a file is whole and in its place, or it does not open', () => {
	const chunkSize = 64 * 1024;
	const sizes = [0, 1, chunkSize - 1, chunkSize, chunkSize + 1, 3 * chunkSize];

	it('round-trips sizes around the chunk edges', async () => {
		const drive = await vectorDrive();
		for (const size of sizes) {
			const sealed = await encryptFile({
				drive,
				fileId: vectors.file_id,
				source: plainFile(size),
				chunkSize
			});
			expect(sealed.size, String(size)).toBe(encryptedSize(size, chunkSize));
			const plain = await decryptFile({ drive, fileId: vectors.file_id, source: sealed });
			expect(plain.size, String(size)).toBe(size);
			expect(await sha256Hex(plain), String(size)).toBe(await sha256Hex(plainFile(size)));
		}
	});

	it('uses 1 MiB chunks unless told otherwise', async () => {
		const drive = await vectorDrive();
		const sealed = await encryptFile({ drive, fileId: vectors.file_id, source: plainFile(10) });
		const header = new DataView(await sealed.slice(0, FILE_HEADER_LEN).arrayBuffer());
		expect(header.getUint32(41, false)).toBe(CHUNK_SIZE);
		expect(CHUNK_SIZE).toBe(1024 * 1024);
	});

	it('refuses a file that was cut, extended, reordered or changed', async () => {
		const drive = await vectorDrive();
		const sealed = await encryptFile({
			drive,
			fileId: vectors.file_id,
			source: plainFile(3 * chunkSize),
			chunkSize
		});
		const step = chunkSize + 16;
		const chunk = (i: number) =>
			sealed.slice(FILE_HEADER_LEN + i * step, FILE_HEADER_LEN + (i + 1) * step);
		const header = sealed.slice(0, FILE_HEADER_LEN);
		const broken: Record<string, Blob> = {
			// The last chunk dropped: the one before it carries no end mark.
			'cut at a chunk edge': new Blob([header, chunk(0), chunk(1)]),
			'cut inside a chunk': sealed.slice(0, sealed.size - 100),
			'a chunk repeated at the end': new Blob([sealed, chunk(2)]),
			'two chunks swapped': new Blob([header, chunk(1), chunk(0), chunk(2)]),
			'a byte of content changed': await altered(sealed, FILE_HEADER_LEN + 1000),
			'a byte of the wrapped key changed': await altered(sealed, FILE_HEADER_LEN - 5),
			'the nonce prefix changed': await altered(sealed, 46),
			'the chunk size changed': await altered(sealed, 44),
			'only the header': header
		};
		for (const [what, source] of Object.entries(broken)) {
			expect(await codeOf(decryptFile({ drive, fileId: vectors.file_id, source })), what).toBe(
				'tampered'
			);
		}
	});

	it('refuses a file served in place of another, or from another vault', async () => {
		const drive = await vectorDrive();
		const sealed = await encryptFile({
			drive,
			fileId: vectors.file_id,
			source: plainFile(500),
			chunkSize
		});
		expect(await codeOf(decryptFile({ drive, fileId: vectors.folder_id, source: sealed }))).toBe(
			'tampered'
		);
		const otherDrive = await driveFromKey(fromBase64(vectors.drive_key), OTHER_DRIVE, 1);
		expect(
			await codeOf(decryptFile({ drive: otherDrive, fileId: vectors.file_id, source: sealed }))
		).toBe('tampered');
		const otherKey = await driveFromKey(new Uint8Array(32).fill(9), DRIVE, 1);
		expect(
			await codeOf(decryptFile({ drive: otherKey, fileId: vectors.file_id, source: sealed }))
		).toBe('tampered');
	});

	it('never writes the same bytes twice for the same file', async () => {
		const drive = await vectorDrive();
		const once = await encryptFile({ drive, fileId: vectors.file_id, source: plainFile(100) });
		const twice = await encryptFile({ drive, fileId: vectors.file_id, source: plainFile(100) });
		expect(await sha256Hex(once)).not.toBe(await sha256Hex(twice));
	});
});

describe('the vault key travels wrapped and signed', () => {
	async function opened(
		recipient: UnlockedVault,
		sender: UnlockedVault,
		w: { wrap: Uint8Array<ArrayBuffer>; signature: Uint8Array<ArrayBuffer> },
		driveId = DRIVE,
		keyVersion = 1
	) {
		return openDriveKey({
			recipient,
			sender: { userId: sender.userId, sigPublic: sender.sigPublic },
			driveId,
			keyVersion,
			...w
		});
	}

	it('a person opens the key of a vault they made', async () => {
		const owner = await alice;
		const made = await createDriveKey({ owner, driveId: DRIVE });
		// ML-KEM-1024: the receiver's key-set format is the wrap's first byte.
		expect(made.wrap[0]).toBe(2);
		expect(made.wrap.length).toBe(keyWrapLen(2));
		expect(made.wrap.length).toBe(1661);
		expect(made.signature.length).toBe(64);
		const drive = await opened(owner, owner, made);
		expect(toBase64(drive.key)).toBe(toBase64(made.drive.key));
		expect(toBase64(drive.metaKey)).toBe(toBase64(made.drive.metaKey));
	}, 120_000);

	it('a key wrapped to another person opens for them and for nobody else', async () => {
		const [a, b] = [await alice, await bob];
		const made = await createDriveKey({ owner: a, driveId: DRIVE });
		const forBob = await wrapDriveKey({
			sender: a,
			recipient: { userId: b.userId, kemPublic: b.kemPublic },
			drive: made.drive
		});
		expect(toBase64((await opened(b, a, forBob)).key)).toBe(toBase64(made.drive.key));
		// Alice holds the vault key, but this wrap is not hers to open.
		expect(await codeOf(opened(a, a, forBob))).toBe('tampered');
	}, 120_000);

	it('refuses a wrap that is changed, moved or from somebody else', async () => {
		const [a, b] = [await alice, await bob];
		const made = await createDriveKey({ owner: a, driveId: DRIVE });
		const flip = (bytes: Uint8Array<ArrayBuffer>, at: number) => {
			const out = bytes.slice();
			out[at] ^= 0x01;
			return out;
		};
		// Every part of the wrap is under the signature.
		for (const at of [5, 40, 1000, made.wrap.length - 3]) {
			expect(await codeOf(opened(a, a, { ...made, wrap: flip(made.wrap, at) })), String(at)).toBe(
				'tampered'
			);
		}
		expect(await codeOf(opened(a, a, { ...made, signature: flip(made.signature, 3) }))).toBe(
			'tampered'
		);
		// Filed under another vault or another key version.
		expect(await codeOf(opened(a, a, made, OTHER_DRIVE))).toBe('tampered');
		expect(await codeOf(opened(a, a, made, DRIVE, 2))).toBe('tampered');
		// Said to be from Bob: his key did not sign it.
		expect(await codeOf(opened(a, b, made))).toBe('tampered');
		// A server that makes its own vault key and wraps it to Alice cannot
		// sign as Alice.
		const forged = await wrapDriveKey({
			sender: b,
			recipient: { userId: a.userId, kemPublic: a.kemPublic },
			drive: await driveFromKey(new Uint8Array(32).fill(7), DRIVE, 1)
		});
		expect(await codeOf(opened(a, a, forged))).toBe('tampered');
	}, 120_000);

	// A person whose key set is of the first format (ML-KEM-768) can still
	// be handed a vault key, and can make a vault.
	it('wraps to and opens with a key set of the first format', async () => {
		const old = await unlockVaultKeys({
			userId: format1.user_id,
			keys: format1.keys as StoredVaultKeys,
			secret: { recoveryPhrase: format1.recovery_phrase }
		});
		const made = await createDriveKey({ owner: old, driveId: DRIVE });
		expect(made.wrap[0]).toBe(1);
		expect(made.wrap.length).toBe(1181);
		expect(toBase64((await opened(old, old, made)).key)).toBe(toBase64(made.drive.key));
		// The version byte is signed: a wrap cannot be relabelled.
		const relabelled = made.wrap.slice();
		relabelled[0] = 2;
		expect(await codeOf(opened(old, old, { ...made, wrap: relabelled }))).toBe('unsupported');
	}, 120_000);
});
