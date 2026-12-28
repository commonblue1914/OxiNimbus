/**
 * A server for vault tests: it stores what it is sent and gives it back,
 * as the real one does, and keeps a record of every byte it was shown so
 * a test can ask whether a name or a file's contents ever reached it.
 *
 * It is wired onto a bare `vi.mock('$lib/api/endpoints/vaultDrives')`
 * (every door mocked) by `playVaultServer`; the code under test and the worker's logic stay real.
 */
import { vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import * as endpoints from '$lib/api/endpoints/vaultDrives';
import type {
	VaultDriveDto,
	VaultItemDto,
	VaultKeyPinDto,
	VaultPersonKeysDto
} from '$lib/api/endpoints/vaultDrives';

const NOW = '2026-12-28T10:00:00Z';

export interface FakeVaultServer {
	drives: VaultDriveDto[];
	items: Map<string, VaultItemDto>;
	blobs: Map<string, Blob>;
	/** Everything the server was sent, as text: JSON bodies, headers, file bytes (latin1). */
	seen: string[];
	/** Who the server takes the caller for. A test changes it to play another person. */
	userId: string;
	/** Public keys by user id, as `GET /people/{id}/keys` gives them. A test may alter one. */
	people: Map<string, VaultPersonKeysDto>;
	/**
	 * By vault, the people in it other than the one who made it (whose
	 * copy is the `drives` entry itself, as before vaults had members).
	 */
	members: Map<string, Map<string, FakeCopy>>;
	/** Who made each vault, while they are still in it. */
	creators: Map<string, string>;
	/** What each person recorded about other people's keys. */
	pins: Map<string, VaultKeyPinDto[]>;
}

/** One person's place in a vault; `wrap` absent: listed without the key. */
export interface FakeCopy {
	role: string;
	wrap?: string;
	signature?: string;
	wrapped_by?: string;
}

function refuse(status: number, reason = 'refused'): never {
	throw new ApiError(status, '', '/api/vault', 'Error', `Vault request refused: ${reason}`);
}

export function playVaultServer(): FakeVaultServer {
	const server: FakeVaultServer = {
		drives: [],
		items: new Map(),
		blobs: new Map(),
		seen: [],
		userId: '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11',
		people: new Map(),
		members: new Map(),
		creators: new Map(),
		pins: new Map()
	};
	const see = (value: unknown) => server.seen.push(JSON.stringify(value));

	const record = (driveId: string) =>
		server.drives.find((d) => d.drive_id === driveId) ?? refuse(404);
	const copyOf = (driveId: string, userId: string): FakeCopy | undefined => {
		if (server.creators.get(driveId) === userId) return record(driveId);
		return server.members.get(driveId)?.get(userId);
	};
	const setCopy = (driveId: string, userId: string, copy: FakeCopy) => {
		if (server.creators.get(driveId) === userId) {
			const drive = record(driveId);
			drive.role = copy.role;
			// The real server lists no vault to somebody without a copy;
			// an empty one does not open, which shows the same.
			drive.wrap = copy.wrap ?? '';
			drive.signature = copy.signature ?? '';
			drive.wrapped_by = copy.wrapped_by ?? userId;
			return;
		}
		const members = server.members.get(driveId) ?? new Map<string, FakeCopy>();
		members.set(userId, copy);
		server.members.set(driveId, members);
	};
	const everyone = (driveId: string): string[] => {
		const creator = server.creators.get(driveId);
		return [...(creator ? [creator] : []), ...(server.members.get(driveId)?.keys() ?? [])];
	};
	/** As the real doors: not in the vault reads as not there. */
	const needMember = (driveId: string): FakeCopy => copyOf(driveId, server.userId) ?? refuse(404);
	const needOwner = (driveId: string) => {
		const own = needMember(driveId);
		if (own.role !== 'owner') refuse(403);
		if (!own.wrap) refuse(400, 'caller_has_no_key');
	};

	// Whoever is asked first is taken for the caller of an unmocked call.
	vi.mocked(endpoints.fetchVaultDrives).mockImplementation(async () => {
		const listed: VaultDriveDto[] = [];
		for (const drive of server.drives) {
			if (server.creators.get(drive.drive_id) === server.userId) {
				listed.push(structuredClone(drive));
				continue;
			}
			const copy = server.members.get(drive.drive_id)?.get(server.userId);
			if (!copy?.wrap || !copy.signature || !copy.wrapped_by) continue;
			listed.push({
				...structuredClone(drive),
				role: copy.role,
				wrap: copy.wrap,
				signature: copy.signature,
				wrapped_by: copy.wrapped_by
			});
		}
		return listed;
	});
	vi.mocked(endpoints.fetchVaultPersonKeys).mockImplementation(async (userId) =>
		structuredClone(server.people.get(userId) ?? refuse(404))
	);
	vi.mocked(endpoints.fetchVaultKeyPins).mockImplementation(async () =>
		structuredClone(server.pins.get(server.userId) ?? [])
	);
	vi.mocked(endpoints.putVaultKeyPin).mockImplementation(async (subjectId, pin) => {
		see(pin);
		const mine = (server.pins.get(server.userId) ?? []).filter((p) => p.subject_id !== subjectId);
		mine.push({ subject_id: subjectId, key_hash: pin.key_hash, signature: pin.signature });
		server.pins.set(server.userId, mine);
	});
	vi.mocked(endpoints.fetchVaultMembers).mockImplementation(async (driveId) => {
		needMember(driveId);
		return {
			rotation_due: record(driveId).rotation_due,
			members: everyone(driveId).map((userId) => {
				const copy = copyOf(driveId, userId) as FakeCopy;
				return {
					user_id: userId,
					username: server.people.get(userId)?.username ?? userId,
					role: copy.role,
					has_key: Boolean(copy.wrap)
				};
			})
		};
	});
	vi.mocked(endpoints.addVaultMember).mockImplementation(async (driveId, sent) => {
		see(sent);
		needOwner(driveId);
		if (sent.key_version !== record(driveId).key_version) refuse(400, 'key_version_mismatch');
		if (!server.people.has(sent.user_id)) refuse(400, 'no_key_set');
		setCopy(driveId, sent.user_id, {
			role: sent.role,
			wrap: sent.wrap,
			signature: sent.signature,
			wrapped_by: server.userId
		});
	});
	vi.mocked(endpoints.setVaultMemberRole).mockImplementation(async (driveId, userId, role) => {
		needOwner(driveId);
		const copy = copyOf(driveId, userId) ?? refuse(404);
		const owners = everyone(driveId).filter((id) => copyOf(driveId, id)?.role === 'owner');
		if (copy.role === 'owner' && role !== 'owner' && owners.length === 1) {
			refuse(400, 'last_owner');
		}
		setCopy(driveId, userId, { ...copy, role });
	});
	vi.mocked(endpoints.rotateVaultKey).mockImplementation(async (driveId, sent) => {
		see(sent);
		needOwner(driveId);
		const drive = record(driveId);
		if (sent.key_version !== drive.key_version + 1) refuse(400, 'key_version_mismatch');
		if (sent.remove) {
			if (server.creators.get(driveId) === sent.remove) server.creators.delete(driveId);
			server.members.get(driveId)?.delete(sent.remove);
		}
		const staying = everyone(driveId);
		if (sent.wraps.some((w) => !staying.includes(w.user_id))) {
			refuse(400, 'wraps_do_not_match_members');
		}
		drive.key_history.push({ key_version: drive.key_version, sealed: sent.previous_key });
		drive.key_version = sent.key_version;
		drive.enc_meta = sent.enc_meta;
		drive.rotation_due = false;
		for (const userId of staying) {
			const made = sent.wraps.find((w) => w.user_id === userId);
			setCopy(driveId, userId, {
				role: (copyOf(driveId, userId) as FakeCopy).role,
				wrap: made?.wrap,
				signature: made?.signature,
				wrapped_by: made ? server.userId : undefined
			});
		}
	});
	vi.mocked(endpoints.leaveVault).mockImplementation(async (driveId) => {
		const own = needMember(driveId);
		const owners = everyone(driveId).filter((id) => copyOf(driveId, id)?.role === 'owner');
		if (own.role === 'owner' && owners.length === 1) refuse(400, 'last_owner');
		if (server.creators.get(driveId) === server.userId) server.creators.delete(driveId);
		else server.members.get(driveId)?.delete(server.userId);
		record(driveId).rotation_due = true;
	});
	vi.mocked(endpoints.adoptVaultKey).mockImplementation(async (driveId, sent) => {
		see(sent);
		const own = needMember(driveId);
		if (sent.key_version !== record(driveId).key_version) refuse(400, 'key_version_mismatch');
		setCopy(driveId, server.userId, {
			role: own.role,
			wrap: sent.wrap,
			signature: sent.signature,
			wrapped_by: server.userId
		});
	});
	vi.mocked(endpoints.createVaultDrive).mockImplementation(async (sent) => {
		see(sent);
		if (server.drives.some((d) => d.drive_id === sent.drive_id)) refuse(409);
		const drive: VaultDriveDto = {
			drive_id: sent.drive_id,
			root_folder_id: crypto.randomUUID(),
			format: 1,
			key_version: 1,
			enc_meta: sent.enc_meta,
			wrap: sent.wrap,
			signature: sent.signature,
			wrapped_by: server.userId,
			role: 'owner',
			rotation_due: false,
			key_history: [],
			used_bytes: 0,
			quota_bytes: null,
			created_at: NOW
		};
		server.drives.push(drive);
		server.creators.set(drive.drive_id, server.userId);
		return structuredClone(drive);
	});
	vi.mocked(endpoints.fetchVaultChildren).mockImplementation(async (folderId) =>
		[...server.items.values()].filter((i) => i.parent_id === folderId).map((i) => ({ ...i }))
	);
	vi.mocked(endpoints.createVaultFolder).mockImplementation(async (sent) => {
		see(sent);
		if (server.items.has(sent.id)) refuse(409);
		const item: VaultItemDto = {
			id: sent.id,
			kind: 'folder',
			parent_id: sent.parent_id,
			key_version: sent.key_version,
			enc_meta: sent.enc_meta,
			created_at: NOW,
			updated_at: NOW
		};
		server.items.set(item.id, item);
		return { ...item };
	});
	vi.mocked(endpoints.uploadVaultFile).mockImplementation(async (sent) => {
		const bytes = new Uint8Array(await sent.sealed.arrayBuffer());
		see({ ...sent, sealed: undefined });
		server.seen.push(new TextDecoder('latin1').decode(bytes));
		const item: VaultItemDto = {
			id: sent.id,
			kind: 'file',
			parent_id: sent.parentId,
			key_version: sent.keyVersion,
			enc_meta: sent.encMeta,
			size: bytes.length,
			created_at: NOW,
			updated_at: NOW
		};
		server.items.set(item.id, item);
		server.blobs.set(item.id, new Blob([bytes]));
		return { ...item };
	});
	vi.mocked(endpoints.fetchVaultFile).mockImplementation(async (id) => {
		return server.blobs.get(id) ?? refuse(404);
	});
	vi.mocked(endpoints.updateVaultItem).mockImplementation(async (_kind, id, change) => {
		see(change);
		const item = server.items.get(id) ?? refuse(404);
		item.enc_meta = change.enc_meta;
		item.key_version = change.key_version;
		if (change.parent_id) item.parent_id = change.parent_id;
	});
	vi.mocked(endpoints.deleteVaultItem).mockImplementation(async (_kind, id) => {
		if (!server.items.delete(id)) refuse(404);
		server.blobs.delete(id);
	});
	return server;
}
