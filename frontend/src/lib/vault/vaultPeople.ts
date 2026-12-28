/**
 * The people of a shared vault, as steps that involve the vault worker
 * and the server (the same split as `vaultFiles.ts`).
 *
 * The server says who somebody's public key is; nothing here believes it
 * unseen. Before a vault key is wrapped to a person, and before a copy
 * signed by a person is opened, their key goes through `checkPerson`:
 *
 * - it must hold together (the worker checks the proof);
 * - it must be the key seen for them before, if any was. What was seen is
 *   kept twice: on the server, signed by this person's own key so the
 *   server cannot write one, and in this browser, so a server that drops
 *   the signed copy is still caught here.
 *
 * A key seen for the first time is accepted and remembered. That first
 * time is the one moment a dishonest server could slip in a key of its
 * own, which is what the security number is for: two people who read the
 * same sixty digits to each other know the server did not.
 *
 * Design: `docs/architecture/vault-sharing.md`.
 */
import { ApiError } from '$lib/api/client';
import {
	addVaultMember,
	adoptVaultKey,
	fetchVaultKeyPins,
	fetchVaultMembers,
	fetchVaultPersonKeys,
	leaveVault as leaveVaultCall,
	putVaultKeyPin,
	rotateVaultKey,
	setVaultMemberRole,
	type VaultDriveDto,
	type VaultKeyPinDto,
	type VaultMemberDto
} from '$lib/api/endpoints/vaultDrives';
import { vaultCall, VaultLockedError } from './vaultClient';

export type VaultRole = 'owner' | 'editor' | 'viewer';
export const VAULT_ROLES: readonly VaultRole[] = ['viewer', 'editor', 'owner'];

/** This person has not set up a vault key, so no key can be wrapped to them. */
export class PersonHasNoKeyError extends Error {
	constructor(readonly userId: string) {
		super('person has no vault key');
		this.name = 'PersonHasNoKeyError';
	}
}

/**
 * The server now gives another key for this person than the one seen
 * before. Nothing is sent to it. Key sets are not replaced in normal use,
 * so this is a fault or an attack until the two people have talked.
 */
export class PersonKeyChangedError extends Error {
	constructor(
		readonly userId: string,
		readonly username: string
	) {
		super('person key changed');
		this.name = 'PersonKeyChangedError';
	}
}

export interface CheckedPerson {
	userId: string;
	username: string;
	/** Sixty digits in twelve groups, to compare with theirs. */
	securityNumber: string;
	/** `true` the first time this key set meets them. */
	firstMeeting: boolean;
}

const LOCAL_PINS = 'oxi-vault-key-pins';

function localPins(): Record<string, string> {
	try {
		const parsed: unknown = JSON.parse(localStorage.getItem(LOCAL_PINS) ?? '{}');
		if (typeof parsed !== 'object' || parsed === null) return {};
		const out: Record<string, string> = {};
		for (const [k, v] of Object.entries(parsed)) if (typeof v === 'string') out[k] = v;
		return out;
	} catch {
		return {};
	}
}

function rememberLocally(key: string, hash: string) {
	try {
		localStorage.setItem(LOCAL_PINS, JSON.stringify({ ...localPins(), [key]: hash }));
	} catch {
		// Private mode or a full store: the signed copy on the server remains.
	}
}

async function ownUserId(): Promise<string> {
	const state = await vaultCall({ op: 'state' });
	// Locked: say so here, before anybody's key is asked for.
	if (!state.unlocked || !state.userId) throw new VaultLockedError();
	return state.userId;
}

/**
 * Checks a person's key and tells the worker it may be used.
 *
 * `pins` saves a request when several people are checked in a row.
 *
 * @throws PersonHasNoKeyError, PersonKeyChangedError
 * @throws VaultError `tampered` when the key does not hold together.
 */
export async function checkPerson(userId: string, pins?: VaultKeyPinDto[]): Promise<CheckedPerson> {
	let keys;
	try {
		keys = await fetchVaultPersonKeys(userId);
	} catch (e) {
		if (e instanceof ApiError && e.status === 404) throw new PersonHasNoKeyError(userId);
		throw e;
	}
	const stored = (pins ?? (await fetchVaultKeyPins())).find((p) => p.subject_id === userId);
	// Per own account: two people who use one browser keep apart.
	const localKey = `${await ownUserId()}:${userId}`;
	const checked = await vaultCall({
		op: 'personCheck',
		person: {
			// The id that was asked for, not the one in the answer: a key is
			// checked for the person it is about to be used for.
			userId,
			format: keys.format,
			kemPublic: keys.kem_public,
			sigPublic: keys.sig_public,
			keyProof: keys.key_proof
		},
		pin: stored ? { keyHash: stored.key_hash, signature: stored.signature } : undefined,
		localHash: localPins()[localKey]
	});
	if (checked.status === 'changed') throw new PersonKeyChangedError(userId, keys.username);
	if (checked.pin) {
		await putVaultKeyPin(userId, {
			key_hash: checked.pin.keyHash,
			signature: checked.pin.signature
		});
	}
	rememberLocally(localKey, checked.keyHash);
	return {
		userId,
		username: keys.username,
		securityNumber: checked.securityNumber,
		firstMeeting: checked.status === 'new'
	};
}

/** The signed-in person's own number, for the other person to compare. */
export async function ownSecurityNumber(): Promise<string> {
	return (await vaultCall({ op: 'ownNumber' })).securityNumber;
}

/**
 * Opens a vault's key in the worker. A copy another person made is
 * checked against that person's key first, and then replaced on the
 * server by one this person wrapped and signed themselves, so the vault
 * keeps opening when the other account is gone.
 */
export async function openVaultKey(dto: VaultDriveDto): Promise<void> {
	const own = await ownUserId();
	const fromAnother = dto.wrapped_by !== own;
	if (fromAnother) await checkPerson(dto.wrapped_by);
	await vaultCall({
		op: 'driveOpen',
		driveId: dto.drive_id,
		keyVersion: dto.key_version,
		wrap: dto.wrap,
		signature: dto.signature,
		wrappedBy: dto.wrapped_by,
		history: dto.key_history.map((h) => ({ keyVersion: h.key_version, sealed: h.sealed }))
	});
	if (!fromAnother) return;
	try {
		const copy = await vaultCall({ op: 'driveShare', driveId: dto.drive_id, recipientId: own });
		await adoptVaultKey(dto.drive_id, {
			key_version: copy.keyVersion,
			wrap: copy.wrap,
			signature: copy.signature
		});
	} catch {
		// The vault is open either way; the next visit tries again.
	}
}

export interface VaultPeople {
	members: VaultMemberDto[];
	/** Somebody who held the key lost access: an owner should replace it. */
	rotationDue: boolean;
}

export async function listMembers(driveId: string): Promise<VaultPeople> {
	const listed = await fetchVaultMembers(driveId);
	return { members: listed.members, rotationDue: listed.rotation_due };
}

/**
 * Adds a person: checks their key, wraps the vault key to it in the
 * worker and has the server store grant and copy together. Also the way
 * to hand the key to somebody who is listed without one.
 */
export async function addMember(
	driveId: string,
	userId: string,
	role: VaultRole
): Promise<CheckedPerson> {
	const person = await checkPerson(userId);
	const copy = await vaultCall({ op: 'driveShare', driveId, recipientId: userId });
	await addVaultMember(driveId, {
		user_id: userId,
		role,
		key_version: copy.keyVersion,
		wrap: copy.wrap,
		signature: copy.signature
	});
	return person;
}

export function changeRole(driveId: string, userId: string, role: VaultRole): Promise<void> {
	return setVaultMemberRole(driveId, userId, role);
}

/**
 * Gives the vault a new key, for everybody who holds the current one
 * except `remove`, who is taken out in the same step. What is already
 * stored stays readable for those who stay; what is stored from now on is
 * sealed under a key the removed person never had.
 *
 * It does not take back what they already read or copied, and the files
 * stored before are not sealed again: somebody who kept the old key and
 * got hold of the stored bytes again could still open those.
 *
 * @returns the new key version, which every later write names, and the
 *   people who were left without a key because theirs could not be used
 *   (no key set any more); they stay listed and an owner can hand them
 *   the key again.
 * @throws PersonKeyChangedError and nothing is changed.
 */
export async function replaceKey(
	driveId: string,
	vaultName: string,
	remove?: string
): Promise<{ keyVersion: number; withoutKey: VaultMemberDto[] }> {
	const own = await ownUserId();
	const { members } = await listMembers(driveId);
	const pins = await fetchVaultKeyPins();
	const recipients: string[] = [];
	const withoutKey: VaultMemberDto[] = [];
	for (const member of members) {
		if (member.user_id === own || member.user_id === remove || !member.has_key) continue;
		try {
			await checkPerson(member.user_id, pins);
			recipients.push(member.user_id);
		} catch (e) {
			if (!(e instanceof PersonHasNoKeyError)) throw e;
			withoutKey.push(member);
		}
	}
	const made = await vaultCall({
		op: 'driveRotate',
		driveId,
		name: vaultName,
		recipientIds: recipients
	});
	let stored = false;
	try {
		await rotateVaultKey(driveId, {
			key_version: made.keyVersion,
			enc_meta: made.encMeta,
			previous_key: made.previousKey,
			wraps: made.wraps.map((w) => ({ user_id: w.userId, wrap: w.wrap, signature: w.signature })),
			remove: remove ?? null
		});
		stored = true;
	} finally {
		await vaultCall({ op: 'driveRotateDone', driveId, stored });
	}
	return { keyVersion: made.keyVersion, withoutKey };
}

export function leaveVault(driveId: string): Promise<void> {
	return leaveVaultCall(driveId);
}
