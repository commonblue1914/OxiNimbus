import { beforeAll, beforeEach, expect, it, vi } from 'vitest';

// Three people, each with a real key set and a worker of their own. The
// steps and the workers' logic are real; the server is played in memory
// and is told who is calling.
vi.mock('$lib/api/endpoints/vaultDrives');

import { playVaultServer, type FakeVaultServer } from './fakeVaultServer.test-util';
import { setVaultTransport, vaultCall } from './vaultClient';
import type { NewVaultKeys } from './vaultCrypto';
import { VaultError } from './vaultErrors';
import {
	createFolder,
	createVault,
	downloadFile,
	listFolder,
	listVaults,
	uploadFile,
	type Vault
} from './vaultFiles';
import {
	addMember,
	changeRole,
	checkPerson,
	leaveVault,
	listMembers,
	ownSecurityNumber,
	PersonHasNoKeyError,
	PersonKeyChangedError,
	replaceKey
} from './vaultPeople';
import { VaultSession } from './vaultSession';

const ALICE = '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11';
const BOB = '0b0b0b0b-8d1c-4d0e-9c69-0d6f6a1d2e22';
const CAROL = '0c0c0c0c-8d1c-4d0e-9c69-0d6f6a1d2e33';
const DAVE = '0d0d0d0d-8d1c-4d0e-9c69-0d6f6a1d2e44';
/**
 * A second key set made in Bob's name by somebody who is not Bob: what a
 * server that wants into a vault would hand out. It is sound in itself
 * (a key set made for another person fails its own proof, see below).
 */
const NOT_BOB = 'a key set in Bob’s name';
const NAMES: Record<string, string> = { [ALICE]: 'alice', [BOB]: 'bob', [CAROL]: 'carol' };
const PASSPHRASE = 'correct horse battery staple';
const NOW = '2026-12-28T10:00:00Z';
const SECRET_TEXT = 'The combination of the safe is 31-41-59.';

const keys = new Map<string, NewVaultKeys>();
let server: FakeVaultServer;
let tabs: Map<string, VaultSession>;
let local: Map<string, string>;

function storedKeys(userId: string) {
	const made = keys.get(userId);
	if (!made) throw new Error('fixture');
	const { verifier: _verifier, wraps, ...rest } = made;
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

function publish(userId: string, from = userId) {
	const made = keys.get(from);
	if (!made) throw new Error('fixture');
	server.people.set(userId, {
		user_id: userId,
		username: NAMES[userId],
		// `from` may be a key set made in this person's name by another.
		format: made.format,
		kem_public: made.kem_public,
		sig_public: made.sig_public,
		key_proof: made.key_proof
	});
}

/**
 * From here on, `userId` is the one at the keyboard: their tab's worker
 * answers and the server takes the calls for theirs. `fresh` is a tab
 * that was just opened and unlocked, with no vault key in memory.
 */
async function as(userId: string, fresh = false) {
	server.userId = userId;
	let worker = tabs.get(userId);
	if (worker && !fresh) {
		const mine = worker;
		setVaultTransport((request) => mine.handle(request));
		return;
	}
	worker = new VaultSession();
	tabs.set(userId, worker);
	const mine = worker;
	setVaultTransport((request) => mine.handle(request));
	await vaultCall({
		op: 'unlock',
		userId,
		keys: storedKeys(userId),
		secret: { passphrase: PASSPHRASE }
	});
}

async function vaultOf(userId: string): Promise<Vault> {
	await as(userId, true);
	const { open, closed } = await listVaults();
	expect(closed).toEqual([]);
	expect(open).toHaveLength(1);
	return open[0];
}

const file = (name: string, body = SECRET_TEXT) => new File([body], name, { type: 'text/plain' });

// One key set per person for the file: stretching a passphrase takes seconds.
beforeAll(async () => {
	for (const userId of [ALICE, BOB, CAROL]) {
		const worker = new VaultSession();
		setVaultTransport((request) => worker.handle(request));
		keys.set(userId, (await vaultCall({ op: 'create', userId, passphrase: PASSPHRASE })).request);
	}
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	keys.set(
		NOT_BOB,
		(await vaultCall({ op: 'create', userId: BOB, passphrase: 'another passphrase' })).request
	);
}, 120_000);

beforeEach(async () => {
	vi.resetAllMocks();
	server = playVaultServer();
	tabs = new Map();
	local = new Map();
	vi.stubGlobal('localStorage', {
		getItem: (k: string) => local.get(k) ?? null,
		setItem: (k: string, v: string) => void local.set(k, v)
	});
	for (const userId of [ALICE, BOB, CAROL]) publish(userId);
	await as(ALICE);
}, 60_000);

it('lets an added person read the vault, and the server still sees no name', async () => {
	const made = await createVault('Family papers');
	const folder = await createFolder(made, made.rootFolderId, 'Taxes');
	await uploadFile(made, folder.id, file('Return 2026.txt'));
	const added = await addMember(made.driveId, BOB, 'editor');
	expect(added).toMatchObject({ userId: BOB, username: 'bob', firstMeeting: true });

	const bobs = await vaultOf(BOB);
	expect(bobs).toMatchObject({ name: 'Family papers', role: 'editor', rotationDue: false });
	const top = await listFolder(bobs, bobs.rootFolderId);
	expect(top.map((e) => e.name)).toEqual(['Taxes']);
	const inside = await listFolder(bobs, top[0].id);
	expect(await (await downloadFile(bobs, inside[0])).text()).toBe(SECRET_TEXT);

	// What Bob adds, Alice reads.
	await uploadFile(bobs, bobs.rootFolderId, file('From Bob.txt', 'hello Alice'));
	await as(ALICE);
	const again = await listFolder(made, made.rootFolderId);
	const fromBob = again.find((e) => e.name === 'From Bob.txt');
	if (!fromBob) throw new Error('not listed');
	expect(await (await downloadFile(made, fromBob)).text()).toBe('hello Alice');

	const seen = server.seen.join('\n');
	for (const secret of ['Family papers', 'Taxes', 'Return 2026', 'From Bob', '31-41-59']) {
		expect(seen).not.toContain(secret);
	}
});

// Without this the vault of somebody whose account was deleted would stop
// opening for everybody they added: their public key is gone, and a copy
// they signed can no longer be checked.
it('replaces a copy made by another person with one of the member’s own', async () => {
	const made = await createVault('Shared');
	await addMember(made.driveId, BOB, 'viewer');
	expect(server.members.get(made.driveId)?.get(BOB)?.wrapped_by).toBe(ALICE);

	await vaultOf(BOB);
	expect(server.members.get(made.driveId)?.get(BOB)?.wrapped_by).toBe(BOB);

	server.people.delete(ALICE);
	const later = await vaultOf(BOB);
	expect(later).toMatchObject({ name: 'Shared', role: 'viewer' });
});

it('says who shared a vault is gone when their copy can no longer be checked', async () => {
	const made = await createVault('Shared');
	await addMember(made.driveId, BOB, 'viewer');
	server.people.delete(ALICE);
	await as(BOB, true);
	const { open, closed } = await listVaults();
	expect(open).toEqual([]);
	expect(closed).toMatchObject([{ driveId: made.driveId, problem: 'sharer_gone' }]);
});

it('remembers a person’s key and shows both sides the same security number', async () => {
	const first = await checkPerson(BOB);
	expect(first.firstMeeting).toBe(true);
	expect(first.securityNumber).toMatch(/^(\d{5} ){11}\d{5}$/);
	expect(server.pins.get(ALICE)).toMatchObject([{ subject_id: BOB }]);
	expect((await checkPerson(BOB)).firstMeeting).toBe(false);

	// What Alice sees for Bob is what Bob sees for himself, and not what
	// anybody sees for Carol.
	await as(BOB);
	expect(await ownSecurityNumber()).toBe(first.securityNumber);
	expect((await checkPerson(CAROL)).securityNumber).not.toBe(first.securityNumber);
});

// The attack the pin exists for: the server hands out a key of its own
// for a person the vault is about to be shared with.
it('sends nothing to a key that is not the one seen before', async () => {
	const made = await createVault('Shared');
	await checkPerson(BOB);
	publish(BOB, NOT_BOB);
	const before = server.seen.length;
	await expect(addMember(made.driveId, BOB, 'editor')).rejects.toBeInstanceOf(
		PersonKeyChangedError
	);
	expect(server.seen.length).toBe(before);
	expect(server.members.get(made.driveId)?.has(BOB) ?? false).toBe(false);
});

it('still notices the changed key when the server drops the signed record', async () => {
	await checkPerson(BOB);
	publish(BOB, NOT_BOB);
	server.pins.clear();
	await expect(checkPerson(BOB)).rejects.toBeInstanceOf(PersonKeyChangedError);
});

it('still notices the changed key in a browser that never met the person', async () => {
	await checkPerson(BOB);
	publish(BOB, NOT_BOB);
	local.clear();
	await expect(checkPerson(BOB)).rejects.toBeInstanceOf(PersonKeyChangedError);
});

// The server cannot talk a browser out of a key by writing a record
// itself: only one this person's own key signed counts.
it('gives no weight to a record this person did not sign', async () => {
	await as(BOB);
	await checkPerson(CAROL);
	const bobsRecord = server.pins.get(BOB) ?? [];
	// The same subject, recorded by somebody else, offered as Alice's.
	server.pins.set(ALICE, structuredClone(bobsRecord));
	await as(ALICE);
	// Carol's real key and a record Alice never signed: a first meeting.
	expect((await checkPerson(CAROL)).firstMeeting).toBe(true);

	// And a forged record cannot make a swapped key look known.
	local.clear();
	publish(BOB, NOT_BOB);
	await as(CAROL);
	await checkPerson(BOB);
	server.pins.set(ALICE, structuredClone(server.pins.get(CAROL) ?? []));
	await as(ALICE);
	expect((await checkPerson(BOB)).firstMeeting).toBe(true);
});

it('refuses a key set that was made for somebody else', async () => {
	// Carol's whole key set, offered as Bob's: its proof names Carol.
	publish(BOB, CAROL);
	await expect(checkPerson(BOB)).rejects.toMatchObject({ code: 'tampered' });
});

it('refuses a public key whose proof does not hold', async () => {
	const bob = server.people.get(BOB);
	const carol = server.people.get(CAROL);
	if (!bob || !carol) throw new Error('fixture');
	// Bob's signing key beside an encryption key he never vouched for.
	server.people.set(BOB, { ...bob, kem_public: carol.kem_public });
	await expect(checkPerson(BOB)).rejects.toMatchObject({ code: 'tampered' });
	expect(server.pins.get(ALICE) ?? []).toEqual([]);
});

it('says so when a person has no vault key yet', async () => {
	const made = await createVault('Shared');
	await expect(addMember(made.driveId, DAVE, 'viewer')).rejects.toBeInstanceOf(PersonHasNoKeyError);
});

it('takes a person out with a new key they cannot use, and keeps the rest readable', async () => {
	const made = await createVault('Project');
	const old = await uploadFile(made, made.rootFolderId, file('Before.txt', 'old words'));
	await addMember(made.driveId, BOB, 'editor');
	await addMember(made.driveId, CAROL, 'viewer');
	// Bob has the vault open in a tab that he keeps.
	const bobs = await vaultOf(BOB);
	const bobsTab = tabs.get(BOB);
	if (!bobsTab) throw new Error('fixture');

	await as(ALICE);
	const done = await replaceKey(made.driveId, 'Project', BOB);
	expect(done).toEqual({ keyVersion: 2, withoutKey: [] });
	const now = { ...made, keyVersion: done.keyVersion };
	const fresh = await uploadFile(now, now.rootFolderId, file('After.txt', 'new words'));
	await createFolder(now, now.rootFolderId, 'Plans');

	// Alice, in the tab that made the change: both.
	expect(await (await downloadFile(now, old)).text()).toBe('old words');
	expect(await (await downloadFile(now, fresh)).text()).toBe('new words');

	// Carol, in a new tab: both, the old one through the kept old key.
	const carols = await vaultOf(CAROL);
	expect(carols).toMatchObject({ name: 'Project', keyVersion: 2, role: 'viewer' });
	const listed = await listFolder(carols, carols.rootFolderId);
	expect(listed.map((e) => e.name).sort()).toEqual(['After.txt', 'Before.txt', 'Plans']);
	for (const [entry, words] of [
		[old, 'old words'],
		[fresh, 'new words']
	] as const) {
		expect(await (await downloadFile(carols, entry)).text()).toBe(words);
	}

	// Bob: not listed any more.
	await as(BOB, true);
	expect(await listVaults()).toEqual({ open: [], closed: [] });
	// And the key his old tab still holds opens nothing made since, even
	// with the stored bytes in hand.
	const sealed = server.blobs.get(fresh.id);
	const item = server.items.get(fresh.id);
	const folder = [...server.items.values()].find((i) => i.kind === 'folder');
	if (!sealed || !item || !folder) throw new Error('fixture');
	const answer = await bobsTab.handle({
		op: 'fileOpen',
		driveId: bobs.driveId,
		fileId: fresh.id,
		source: sealed
	});
	expect(answer.ok).toBe(false);
	const places = [item, folder].map((i) => ({
		place: {
			kind: i.kind === 'folder' ? ('folder' as const) : ('file' as const),
			itemId: i.id,
			parentId: i.parent_id
		},
		encMeta: i.enc_meta ?? '',
		keyVersion: i.key_version ?? undefined
	}));
	const names = await bobsTab.handle({ op: 'metaOpen', driveId: bobs.driveId, items: places });
	expect(names).toMatchObject({ ok: true, result: { metas: [null, null] } });
	// The same boxes at the same places do open for somebody who stayed.
	await as(ALICE);
	const alices = await vaultCall({ op: 'metaOpen', driveId: bobs.driveId, items: places });
	expect(alices.metas.map((m) => m?.name)).toEqual(['After.txt', 'Plans']);
});

it('keeps every earlier key reachable after the key was replaced twice', async () => {
	const made = await createVault('Project');
	const one = await uploadFile(made, made.rootFolderId, file('One.txt', 'first'));
	await addMember(made.driveId, BOB, 'editor');
	const second = await replaceKey(made.driveId, 'Project');
	const v2 = { ...made, keyVersion: second.keyVersion };
	const two = await uploadFile(v2, v2.rootFolderId, file('Two.txt', 'second'));
	const third = await replaceKey(made.driveId, 'Project');
	expect(third.keyVersion).toBe(3);

	const bobs = await vaultOf(BOB);
	expect(await (await downloadFile(bobs, one)).text()).toBe('first');
	expect(await (await downloadFile(bobs, two)).text()).toBe('second');
});

it('marks a vault for a new key when somebody leaves, until an owner makes one', async () => {
	const made = await createVault('Project');
	await addMember(made.driveId, BOB, 'editor');
	await vaultOf(BOB);
	await leaveVault(made.driveId);
	expect(await listVaults()).toEqual({ open: [], closed: [] });

	const alices = await vaultOf(ALICE);
	expect(alices.rotationDue).toBe(true);
	expect((await listMembers(alices.driveId)).members.map((m) => m.user_id)).toEqual([ALICE]);
	await replaceKey(alices.driveId, 'Project');
	expect((await vaultOf(ALICE)).rotationDue).toBe(false);
});

it('leaves somebody whose key set is gone in the list without a key', async () => {
	const made = await createVault('Project');
	await addMember(made.driveId, BOB, 'editor');
	await addMember(made.driveId, CAROL, 'editor');
	server.people.delete(CAROL);
	const done = await replaceKey(made.driveId, 'Project');
	expect(done.withoutKey.map((m) => m.user_id)).toEqual([CAROL]);
	const { members } = await listMembers(made.driveId);
	expect(members.find((m) => m.user_id === CAROL)).toMatchObject({ has_key: false });
	expect(members.find((m) => m.user_id === BOB)).toMatchObject({ has_key: true });
});

it('changes nothing when a member’s key is not the one seen before', async () => {
	const made = await createVault('Project');
	await addMember(made.driveId, BOB, 'editor');
	publish(BOB, NOT_BOB);
	await expect(replaceKey(made.driveId, 'Project')).rejects.toBeInstanceOf(PersonKeyChangedError);
	expect(server.drives[0].key_version).toBe(1);
});

// A key that was made and then refused by the server must not become the
// one this tab writes under: everything sealed with it would be lost.
it('keeps writing under the old key when the server refuses the new one', async () => {
	const made = await createVault('Project');
	server.drives[0].key_version = 5;
	await expect(replaceKey(made.driveId, 'Project')).rejects.toMatchObject({ status: 400 });
	server.drives[0].key_version = 1;
	const stored = await uploadFile(made, made.rootFolderId, file('Still.txt', 'same key'));
	await as(ALICE, true);
	const { open } = await listVaults();
	expect(await (await downloadFile(open[0], stored)).text()).toBe('same key');
});

it('shows a changed role the next time the vault is listed', async () => {
	const made = await createVault('Project');
	await addMember(made.driveId, BOB, 'viewer');
	await changeRole(made.driveId, BOB, 'owner');
	expect((await vaultOf(BOB)).role).toBe('owner');
});

it('does not wrap a key to a person who was not checked', async () => {
	const made = await createVault('Project');
	await expect(
		vaultCall({ op: 'driveShare', driveId: made.driveId, recipientId: BOB })
	).rejects.toBeInstanceOf(VaultError);
});
