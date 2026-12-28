/**
 * What a person does in a vault, as steps that involve both the vault
 * worker and the server.
 *
 * The order is the same everywhere: the worker encrypts, the server
 * stores what it was given, and on the way back the worker opens what
 * the server returned. Nothing readable is sent, and nothing the server
 * returns is shown before the worker has opened it at the place it was
 * made for (an item's name opens only for that item, in that folder, in
 * that vault).
 *
 * An item whose name does not open is kept in the list with `name: null`
 * and shown as unreadable, so that it can still be deleted.
 * Design: `docs/architecture/vault-drives.md`.
 */
import {
	createVaultDrive,
	createVaultFolder,
	deleteVaultItem,
	fetchVaultChildren,
	fetchVaultDrives,
	fetchVaultFile,
	updateVaultItem,
	uploadVaultFile,
	type VaultDriveDto,
	type VaultItemDto,
	type VaultItemKind
} from '$lib/api/endpoints/vaultDrives';
import { VaultLockedError, vaultCall } from './vaultClient';
import { VaultError } from './vaultErrors';
import {
	PersonHasNoKeyError,
	PersonKeyChangedError,
	openVaultKey,
	type VaultRole
} from './vaultPeople';
import type { VaultMeta } from './vaultDriveCrypto';

/** A vault whose key is open in the worker. */
export interface Vault {
	driveId: string;
	rootFolderId: string;
	keyVersion: number;
	/** `null`: the name did not open. */
	name: string | null;
	usedBytes: number;
	quotaBytes: number | null;
	createdAt: string;
	/** What the signed-in person may do here. */
	role: VaultRole;
	/** Somebody who held the key lost access. An owner replaces the key. */
	rotationDue: boolean;
}

/** A vault in the list whose key could not be opened here. */
export interface ClosedVault {
	driveId: string;
	createdAt: string;
	/**
	 * A `VaultError` code, `failed`, or: `key_changed` (the person who
	 * shared it now has another key than the one seen before),
	 * `sharer_gone` (their key can no longer be looked up).
	 */
	problem: string;
}

export interface VaultEntry {
	id: string;
	kind: VaultItemKind;
	parentId: string;
	/** `null`: unreadable. It can be deleted and nothing else. */
	name: string | null;
	/** Files: plain size, as the uploader's browser recorded it. */
	size: number | null;
	type: string | null;
	/** Files: last change on the uploader's device, milliseconds since 1970. */
	modified: number | null;
	createdAt: string;
}

function newId(): string {
	return crypto.randomUUID();
}

function roleOf(dto: VaultDriveDto): VaultRole {
	// A role the vault doors do not hand out reads as the least one.
	return dto.role === 'owner' || dto.role === 'editor' ? dto.role : 'viewer';
}

async function openVault(dto: VaultDriveDto): Promise<Vault> {
	await openVaultKey(dto);
	const opened = await vaultCall({
		op: 'metaOpen',
		driveId: dto.drive_id,
		items: [{ place: { kind: 'drive', itemId: dto.drive_id }, encMeta: dto.enc_meta }]
	});
	return {
		driveId: dto.drive_id,
		rootFolderId: dto.root_folder_id,
		keyVersion: dto.key_version,
		name: opened.metas[0]?.name ?? null,
		usedBytes: dto.used_bytes,
		quotaBytes: dto.quota_bytes ?? null,
		createdAt: dto.created_at,
		role: roleOf(dto),
		rotationDue: dto.rotation_due
	};
}

/**
 * The person's vaults, opened. One that does not open (its stored key
 * was altered, or was made by a newer version) is listed as closed and
 * does not keep the others from opening.
 *
 * @throws VaultLockedError when the vault key is not open in this tab.
 */
export async function listVaults(): Promise<{ open: Vault[]; closed: ClosedVault[] }> {
	const open: Vault[] = [];
	const closed: ClosedVault[] = [];
	for (const dto of await fetchVaultDrives()) {
		try {
			open.push(await openVault(dto));
		} catch (e) {
			if (e instanceof VaultLockedError) throw e;
			closed.push({
				driveId: dto.drive_id,
				createdAt: dto.created_at,
				problem:
					e instanceof PersonKeyChangedError
						? 'key_changed'
						: e instanceof PersonHasNoKeyError
							? 'sharer_gone'
							: e instanceof VaultError
								? e.code
								: 'failed'
			});
		}
	}
	return { open, closed };
}

/** Make a vault: its key and its name are made in the worker, and the server stores both sealed. */
export async function createVault(name: string): Promise<Vault> {
	const driveId = newId();
	const made = await vaultCall({ op: 'driveCreate', driveId, name });
	const dto = await createVaultDrive({
		drive_id: driveId,
		wrap: made.wrap,
		signature: made.signature,
		enc_meta: made.encMeta
	});
	return {
		driveId,
		rootFolderId: dto.root_folder_id,
		keyVersion: dto.key_version,
		name,
		usedBytes: dto.used_bytes,
		quotaBytes: dto.quota_bytes ?? null,
		createdAt: dto.created_at,
		role: 'owner',
		rotationDue: false
	};
}

function entry(dto: VaultItemDto, meta: VaultMeta | null): VaultEntry {
	return {
		id: dto.id,
		kind: dto.kind === 'folder' ? 'folder' : 'file',
		parentId: dto.parent_id,
		name: meta?.name ?? null,
		size: meta?.size ?? null,
		type: meta?.type ?? null,
		modified: meta?.modified ?? null,
		createdAt: dto.created_at
	};
}

/** What is in a folder: folders first, then files, each by name. Unreadable items last. */
export async function listFolder(vault: Vault, folderId: string): Promise<VaultEntry[]> {
	const dtos = await fetchVaultChildren(folderId);
	const readable = dtos.filter((d) => d.enc_meta);
	const opened = await vaultCall({
		op: 'metaOpen',
		driveId: vault.driveId,
		items: readable.map((d) => ({
			place: {
				kind: d.kind === 'folder' ? 'folder' : 'file',
				itemId: d.id,
				// The folder that was asked for, not the one the server says the
				// item is in: a name opens only where it was put.
				parentId: folderId
			},
			encMeta: d.enc_meta as string,
			// Sealed under the key the vault had when it was last written.
			keyVersion: d.key_version ?? undefined
		}))
	});
	const metas = new Map(readable.map((d, i) => [d.id, opened.metas[i]]));
	const entries = dtos.map((d) => entry({ ...d, parent_id: folderId }, metas.get(d.id) ?? null));
	const rank = (e: VaultEntry) => (e.name === null ? 2 : e.kind === 'folder' ? 0 : 1);
	return entries.sort(
		(a, b) => rank(a) - rank(b) || (a.name ?? a.id).localeCompare(b.name ?? b.id)
	);
}

export async function createFolder(
	vault: Vault,
	parentId: string,
	name: string
): Promise<VaultEntry> {
	const id = newId();
	const sealed = await vaultCall({
		op: 'metaSeal',
		driveId: vault.driveId,
		place: { kind: 'folder', itemId: id, parentId },
		meta: { name }
	});
	const dto = await createVaultFolder({
		id,
		parent_id: parentId,
		key_version: vault.keyVersion,
		enc_meta: sealed.encMeta
	});
	return entry(dto, { name });
}

/** Encrypt a file in the worker and store it. The server gets no name, type or plain size. */
export async function uploadFile(vault: Vault, parentId: string, file: File): Promise<VaultEntry> {
	const id = newId();
	const meta: VaultMeta = {
		name: file.name,
		size: file.size,
		modified: file.lastModified
	};
	if (file.type) meta.type = file.type;
	// The name first: a name that cannot be stored is found out before a
	// large file is encrypted.
	const sealedMeta = await vaultCall({
		op: 'metaSeal',
		driveId: vault.driveId,
		place: { kind: 'file', itemId: id, parentId },
		meta
	});
	const sealed = await vaultCall({
		op: 'fileSeal',
		driveId: vault.driveId,
		fileId: id,
		source: file
	});
	const dto = await uploadVaultFile({
		id,
		parentId,
		keyVersion: vault.keyVersion,
		encMeta: sealedMeta.encMeta,
		sealed: sealed.sealed
	});
	return entry(dto, meta);
}

/**
 * Fetch a file and open it in the worker.
 *
 * @throws VaultError `tampered` when the stored bytes are not the ones
 *   that were uploaded as this file: nothing of it is handed back.
 */
export async function downloadFile(vault: Vault, file: VaultEntry): Promise<Blob> {
	const sealed = await fetchVaultFile(file.id);
	const opened = await vaultCall({
		op: 'fileOpen',
		driveId: vault.driveId,
		fileId: file.id,
		source: sealed,
		type: file.type ?? undefined
	});
	return opened.plain;
}

function metaOf(item: VaultEntry, name: string): VaultMeta {
	const meta: VaultMeta = { name };
	if (item.type !== null) meta.type = item.type;
	if (item.size !== null) meta.size = item.size;
	if (item.modified !== null) meta.modified = item.modified;
	return meta;
}

async function reseal(vault: Vault, item: VaultEntry, name: string, parentId: string) {
	return vaultCall({
		op: 'metaSeal',
		driveId: vault.driveId,
		place: { kind: item.kind, itemId: item.id, parentId },
		meta: metaOf(item, name)
	});
}

export async function renameEntry(vault: Vault, item: VaultEntry, name: string): Promise<void> {
	const sealed = await reseal(vault, item, name, item.parentId);
	await updateVaultItem(item.kind, item.id, {
		enc_meta: sealed.encMeta,
		key_version: vault.keyVersion
	});
}

/** Move within the vault. The name is sealed again, for its new folder. */
export async function moveEntry(vault: Vault, item: VaultEntry, parentId: string): Promise<void> {
	if (item.name === null) throw new Error('unreadable item');
	const sealed = await reseal(vault, item, item.name, parentId);
	await updateVaultItem(item.kind, item.id, {
		enc_meta: sealed.encMeta,
		key_version: vault.keyVersion,
		parent_id: parentId
	});
}

export function deleteEntry(item: VaultEntry): Promise<void> {
	return deleteVaultItem(item.kind, item.id);
}
