import { beforeAll, beforeEach, expect, it, vi } from 'vitest';

// The steps and the worker's logic are real; the server is played in
// memory and remembers every byte it was shown.
vi.mock('$lib/api/endpoints/vaultDrives', () => ({
	fetchVaultDrives: vi.fn(),
	createVaultDrive: vi.fn(),
	fetchVaultChildren: vi.fn(),
	createVaultFolder: vi.fn(),
	uploadVaultFile: vi.fn(),
	fetchVaultFile: vi.fn(),
	updateVaultItem: vi.fn(),
	deleteVaultItem: vi.fn()
}));

import { playVaultServer, type FakeVaultServer } from './fakeVaultServer.test-util';
import { setVaultTransport, vaultCall, VaultLockedError } from './vaultClient';
import type { NewVaultKeys } from './vaultCrypto';
import { VaultError } from './vaultErrors';
import {
	createFolder,
	createVault,
	deleteEntry,
	downloadFile,
	listFolder,
	listVaults,
	moveEntry,
	renameEntry,
	uploadFile
} from './vaultFiles';
import { VaultSession } from './vaultSession';

const USER = '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11';
const PASSPHRASE = 'correct horse battery staple';
const NOW = '2026-12-28T10:00:00Z';
const SECRET_NAME = 'Tax return 2026 (final).pdf';
const SECRET_TEXT = 'The combination of the safe is 31-41-59.';

let keys: NewVaultKeys;
let server: FakeVaultServer;

function storedKeys() {
	const { verifier: _verifier, wraps, ...rest } = keys;
	return {
		...rest,
		created_at: NOW,
		updated_at: NOW,
		wraps: [
			{ method: 'passphrase' as const, created_at: NOW, ...wraps.passphrase },
			{ method: 'recovery' as const, created_at: NOW, ...wraps.recovery }
		]
	};
}

/** A tab that has just been opened and unlocked: nothing of a vault is in memory. */
async function freshTab() {
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	await vaultCall({
		op: 'unlock',
		userId: USER,
		keys: storedKeys(),
		secret: { passphrase: PASSPHRASE }
	});
}

// One key set for the file: stretching a passphrase takes seconds.
beforeAll(async () => {
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	keys = (await vaultCall({ op: 'create', userId: USER, passphrase: PASSPHRASE })).request;
}, 60_000);

beforeEach(async () => {
	vi.resetAllMocks();
	server = playVaultServer();
	await freshTab();
}, 60_000);

const text = (blob: Blob) => blob.text();

it('keeps a vault, a folder and a file readable across tabs', async () => {
	const made = await createVault('Family papers');
	const folder = await createFolder(made, made.rootFolderId, 'Taxes');
	const file = new File([SECRET_TEXT], SECRET_NAME, {
		type: 'application/pdf',
		lastModified: 1_798_000_000_000
	});
	await uploadFile(made, folder.id, file);

	await freshTab();
	const { open, closed } = await listVaults();
	expect(closed).toEqual([]);
	expect(open.map((v) => v.name)).toEqual(['Family papers']);
	const top = await listFolder(open[0], open[0].rootFolderId);
	expect(top.map((e) => [e.kind, e.name])).toEqual([['folder', 'Taxes']]);
	const inside = await listFolder(open[0], top[0].id);
	expect(inside).toMatchObject([
		{
			kind: 'file',
			name: SECRET_NAME,
			size: SECRET_TEXT.length,
			type: 'application/pdf',
			modified: 1_798_000_000_000
		}
	]);
	const plain = await downloadFile(open[0], inside[0]);
	expect(await text(plain)).toBe(SECRET_TEXT);
	expect(plain.type).toBe('application/pdf');
});

// The promise the whole feature makes. A step that sent a name beside its
// sealed copy, or the plain file, would pass every other test here.
it('shows the server no name, no type and no contents', async () => {
	const made = await createVault('Family papers');
	const folder = await createFolder(made, made.rootFolderId, 'Taxes');
	const file = new File([SECRET_TEXT], SECRET_NAME, { type: 'application/pdf' });
	const stored = await uploadFile(made, folder.id, file);
	await renameEntry(made, stored, 'Renamed in secret.pdf');
	await moveEntry(made, { ...stored, name: 'Renamed in secret.pdf' }, made.rootFolderId);

	const seen = server.seen.join('\n');
	for (const secret of [
		'Family papers',
		'Taxes',
		SECRET_NAME,
		'Renamed in secret',
		'application/pdf',
		SECRET_TEXT,
		'31-41-59'
	]) {
		expect(seen).not.toContain(secret);
	}
	// What it stores for the file is the vault layout, not the file.
	const blob = server.blobs.get(stored.id) as Blob;
	expect(await blob.slice(0, 4).text()).toBe('OXNV');
	expect(blob.size).toBeGreaterThan(SECRET_TEXT.length + 112);
});

it('renames and moves by sealing the name again for its place', async () => {
	const made = await createVault('Work');
	const a = await createFolder(made, made.rootFolderId, 'A');
	const b = await createFolder(made, made.rootFolderId, 'B');
	const file = await uploadFile(made, a.id, new File(['x'], 'notes.txt'));

	await renameEntry(made, file, 'minutes.txt');
	expect((await listFolder(made, a.id)).map((e) => e.name)).toEqual(['minutes.txt']);

	await moveEntry(made, { ...file, name: 'minutes.txt' }, b.id);
	expect(await listFolder(made, a.id)).toEqual([]);
	const moved = await listFolder(made, b.id);
	expect(moved.map((e) => e.name)).toEqual(['minutes.txt']);
	expect(await text(await downloadFile(made, moved[0]))).toBe('x');
});

// A server that puts an item somewhere else, or hands one item's name to
// another, must not be believed: the name opens only where it was sealed.
it('shows an item the server moved or relabelled as unreadable', async () => {
	const made = await createVault('Work');
	const a = await createFolder(made, made.rootFolderId, 'A');
	const first = await uploadFile(made, made.rootFolderId, new File(['1'], 'first.txt'));
	const second = await uploadFile(made, made.rootFolderId, new File(['2'], 'second.txt'));

	(server.items.get(first.id) as { parent_id: string }).parent_id = a.id;
	const inA = await listFolder(made, a.id);
	expect(inA).toMatchObject([{ id: first.id, name: null }]);

	(server.items.get(second.id) as { enc_meta: string }).enc_meta = server.items.get(a.id)
		?.enc_meta as string;
	const top = await listFolder(made, made.rootFolderId);
	expect(top.find((e) => e.id === second.id)?.name).toBeNull();
	// Unreadable is not stuck: it can still be deleted.
	await deleteEntry(inA[0]);
	expect(await listFolder(made, a.id)).toEqual([]);
});

it('hands back nothing of a file whose stored bytes were changed or swapped', async () => {
	const made = await createVault('Work');
	const one = await uploadFile(made, made.rootFolderId, new File([SECRET_TEXT], 'one.txt'));
	const two = await uploadFile(made, made.rootFolderId, new File(['other'], 'two.txt'));

	// Another file of the same vault, served in this one's place.
	server.blobs.set(one.id, server.blobs.get(two.id) as Blob);
	await expect(downloadFile(made, one)).rejects.toMatchObject({ code: 'tampered' });

	// One bit of the contents flipped.
	const bytes = new Uint8Array(await (server.blobs.get(two.id) as Blob).arrayBuffer());
	bytes[bytes.length - 1] ^= 1;
	server.blobs.set(two.id, new Blob([bytes]));
	await expect(downloadFile(made, two)).rejects.toBeInstanceOf(VaultError);

	// Cut short at a chunk boundary: the last chunk is marked, so a file
	// that ends early is not a shorter file.
	const big = new Uint8Array(2 * 1024 * 1024 + 5).fill(7);
	const large = await uploadFile(made, made.rootFolderId, new File([big], 'large.bin'));
	const whole = server.blobs.get(large.id) as Blob;
	server.blobs.set(large.id, whole.slice(0, 112 + 1024 * 1024 + 16));
	await expect(downloadFile(made, large)).rejects.toMatchObject({ code: 'tampered' });
	server.blobs.set(large.id, whole);
	expect((await downloadFile(made, large)).size).toBe(big.length);
});

it('lists a vault whose stored key was altered as closed, and opens the others', async () => {
	const good = await createVault('Good');
	const bad = await createVault('Bad');
	const stored = server.drives.find((d) => d.drive_id === bad.driveId);
	if (!stored) throw new Error('fixture');
	// The key of one vault offered as the key of another.
	stored.wrap = (server.drives.find((d) => d.drive_id === good.driveId) as { wrap: string }).wrap;

	await freshTab();
	const { open, closed } = await listVaults();
	expect(open.map((v) => v.name)).toEqual(['Good']);
	expect(closed).toMatchObject([{ driveId: bad.driveId, problem: 'tampered' }]);
});

it('refuses a vault key that says somebody else wrapped it', async () => {
	await createVault('Mine');
	server.drives[0].wrapped_by = '00000000-0000-4000-8000-000000000001';
	await freshTab();
	const { open, closed } = await listVaults();
	expect(open).toEqual([]);
	expect(closed).toMatchObject([{ problem: 'unsupported' }]);
});

it('forgets every vault key when the vault key is locked', async () => {
	const made = await createVault('Work');
	await createFolder(made, made.rootFolderId, 'A');
	await vaultCall({ op: 'lock' });
	await expect(listFolder(made, made.rootFolderId)).rejects.toBeInstanceOf(VaultLockedError);
	await expect(listVaults()).rejects.toBeInstanceOf(VaultLockedError);
	await expect(createVault('Another')).rejects.toBeInstanceOf(VaultLockedError);
	// Unlocking again is not enough for an old handle: the vault's own key
	// is opened from the server's copy again.
	await vaultCall({
		op: 'unlock',
		userId: USER,
		keys: storedKeys(),
		secret: { passphrase: PASSPHRASE }
	});
	await expect(listFolder(made, made.rootFolderId)).rejects.toBeInstanceOf(VaultLockedError);
	const { open } = await listVaults();
	expect((await listFolder(open[0], open[0].rootFolderId)).map((e) => e.name)).toEqual(['A']);
});

it('refuses a name that cannot be stored before anything is sent', async () => {
	const made = await createVault('Work');
	const before = server.seen.length;
	for (const name of ['', ' padded ', 'a/b', '..', 'x'.repeat(256)]) {
		await expect(createFolder(made, made.rootFolderId, name)).rejects.toMatchObject({
			code: 'invalid_name'
		});
	}
	await expect(createVault('a\\b')).rejects.toMatchObject({ code: 'invalid_name' });
	expect(server.seen.length).toBe(before);
	expect(server.drives).toHaveLength(1);
});
