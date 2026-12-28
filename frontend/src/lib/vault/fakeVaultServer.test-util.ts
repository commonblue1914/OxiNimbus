/**
 * A server for vault tests: it stores what it is sent and gives it back,
 * as the real one does, and keeps a record of every byte it was shown so
 * a test can ask whether a name or a file's contents ever reached it.
 *
 * It is wired onto a `vi.mock('$lib/api/endpoints/vaultDrives')` by
 * `playVaultServer`; the code under test and the worker's logic stay real.
 */
import { vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import * as endpoints from '$lib/api/endpoints/vaultDrives';
import type { VaultDriveDto, VaultItemDto } from '$lib/api/endpoints/vaultDrives';

const NOW = '2026-12-28T10:00:00Z';

export interface FakeVaultServer {
	drives: VaultDriveDto[];
	items: Map<string, VaultItemDto>;
	blobs: Map<string, Blob>;
	/** Everything the server was sent, as text: JSON bodies, headers, file bytes (latin1). */
	seen: string[];
}

function refuse(status: number): never {
	throw new ApiError(status, '', '/api/vault', 'Error', 'refused');
}

export function playVaultServer(): FakeVaultServer {
	const server: FakeVaultServer = { drives: [], items: new Map(), blobs: new Map(), seen: [] };
	const see = (value: unknown) => server.seen.push(JSON.stringify(value));

	vi.mocked(endpoints.fetchVaultDrives).mockImplementation(async () =>
		structuredClone(server.drives)
	);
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
			wrapped_by: '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11',
			used_bytes: 0,
			quota_bytes: null,
			created_at: NOW
		};
		server.drives.push(drive);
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
