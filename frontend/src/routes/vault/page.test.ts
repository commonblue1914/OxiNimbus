import { beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';

// The page, both stores' logic, the steps and the worker's logic are real.
// The server is played in memory; the app-wide dialogs, which the root
// layout renders, are answered from `answers` below.
vi.mock('$lib/api/endpoints/vault', () => ({
	fetchVaultStatus: vi.fn(),
	fetchVaultKeys: vi.fn(),
	createVaultKeys: vi.fn(),
	replaceVaultKeyWrap: vi.fn()
}));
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
const { session, dialogs } = vi.hoisted(() => ({
	session: {
		loaded: true,
		load: vi.fn(),
		user: { id: '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11', username: 'alice' }
	},
	dialogs: {
		/** What the person types into the next prompts, in order. */
		answers: [] as string[],
		/** Every dialog that was opened. */
		opened: [] as { title: string; message?: string; danger?: boolean }[],
		/** The error the last dialog would have shown, had its action failed. */
		lastError: null as string | null
	}
}));
vi.mock('$lib/stores/session.svelte', () => ({ session }));
vi.mock('$lib/stores/dialogs.svelte', () => {
	const run = async (
		opts: { title: string; message?: string; danger?: boolean },
		action: () => Promise<void> | void
	) => {
		dialogs.opened.push({ title: opts.title, message: opts.message, danger: opts.danger });
		dialogs.lastError = null;
		try {
			await action();
		} catch (e) {
			dialogs.lastError = e instanceof Error ? e.message : String(e);
		}
	};
	return {
		promptDialog: (opts: {
			title: string;
			message?: string;
			action?: (value: string) => Promise<void> | void;
		}) => run(opts, () => opts.action?.(dialogs.answers.shift() ?? '')),
		confirmDialog: (opts: {
			title: string;
			message?: string;
			danger?: boolean;
			action?: () => Promise<void> | void;
		}) => run(opts, () => opts.action?.())
	};
});

import { fetchVaultKeys, fetchVaultStatus } from '$lib/api/endpoints/vault';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { vault } from '$lib/stores/vault.svelte';
import { playVaultServer, type FakeVaultServer } from '$lib/vault/fakeVaultServer.test-util';
import { setVaultTransport, vaultCall } from '$lib/vault/vaultClient';
import type { NewVaultKeys } from '$lib/vault/vaultCrypto';
import { VaultSession } from '$lib/vault/vaultSession';
import VaultsPage from './+page.svelte';

const PASSPHRASE = 'correct horse battery staple';
const NOW = '2026-12-28T10:00:00Z';
const LONG = { timeout: 20_000 };

let keys: NewVaultKeys;
let hasKeys = true;
let enabled = true;
let server: FakeVaultServer;

beforeAll(async () => {
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	keys = (await vaultCall({ op: 'create', userId: session.user.id, passphrase: PASSPHRASE }))
		.request;
}, 60_000);

beforeEach(() => {
	cleanup();
	vi.resetAllMocks();
	vault.reset();
	hasKeys = true;
	enabled = true;
	dialogs.answers = [];
	dialogs.opened = [];
	dialogs.lastError = null;
	const worker = new VaultSession();
	setVaultTransport((request) => worker.handle(request));
	serverConfig.features = { ...serverConfig.features, vaults: true };
	server = playVaultServer();

	vi.mocked(fetchVaultStatus).mockImplementation(async () => ({ enabled, has_keys: hasKeys }));
	vi.mocked(fetchVaultKeys).mockImplementation(async () => {
		if (!hasKeys) return null;
		const { verifier: _verifier, wraps, ...rest } = keys;
		return {
			...rest,
			created_at: NOW,
			updated_at: NOW,
			wraps: [
				{ method: 'passphrase', created_at: NOW, ...wraps.passphrase },
				{ method: 'recovery', created_at: NOW, ...wraps.recovery }
			]
		};
	});
});

const type = (id: string, value: string) =>
	fireEvent.input(screen.getByTestId(id), { target: { value } });
const press = (id: string) => fireEvent.click(screen.getByTestId(id));

async function unlocked() {
	render(VaultsPage);
	await screen.findByTestId('vaults-unlock');
	await type('vaults-passphrase', PASSPHRASE);
	await fireEvent.submit(screen.getByTestId('vaults-unlock'));
	await screen.findByTestId('vaults-list', undefined, LONG);
}

async function inNewVault(name: string) {
	await unlocked();
	dialogs.answers.push(name);
	await press('vaults-new');
	const row = await screen.findByText(name, undefined, LONG);
	await fireEvent.click(row);
	await screen.findByTestId('vaults-folder');
}

async function addFile(file: File) {
	const input = screen.getByTestId('vaults-file-input') as HTMLInputElement;
	Object.defineProperty(input, 'files', { value: [file], configurable: true });
	await fireEvent.change(input);
	await screen.findByText(file.name, undefined, LONG);
}

it('says so where vaults are off, and sends a person with no key to set one up', async () => {
	enabled = false;
	render(VaultsPage);
	await screen.findByTestId('vaults-off');
	expect(screen.queryByTestId('vaults-unlock')).toBeNull();

	cleanup();
	vault.reset();
	enabled = true;
	hasKeys = false;
	render(VaultsPage);
	const link = await screen.findByTestId('vaults-setup-link');
	expect(link.getAttribute('href')).toBe('/profile/vault');
});

it('asks for the passphrase, refuses a wrong one, and lists nothing before it is right', async () => {
	render(VaultsPage);
	await screen.findByTestId('vaults-unlock');
	await type('vaults-passphrase', 'not the passphrase at all');
	await fireEvent.submit(screen.getByTestId('vaults-unlock'));
	const error = await screen.findByTestId('vaults-error', undefined, LONG);
	expect(error.textContent).toContain('not right');
	expect(screen.queryByTestId('vaults-list')).toBeNull();
	// The unlock asked the server for nothing about vaults.
	expect(server.seen).toEqual([]);
});

it('makes a vault, a folder and a file, and the server is shown none of the names', async () => {
	await inNewVault('Family papers');

	dialogs.answers.push('Taxes');
	await press('vaults-new-folder');
	await screen.findByText('Taxes', undefined, LONG);

	await addFile(new File(['the contents'], 'return-2026.pdf', { type: 'application/pdf' }));
	expect(screen.getByText('12 B', { exact: false })).toBeTruthy();

	const seen = server.seen.join('\n');
	for (const secret of ['Family papers', 'Taxes', 'return-2026', 'the contents']) {
		expect(seen).not.toContain(secret);
	}

	// Into the folder and back by the path.
	await fireEvent.click(screen.getByText('Taxes'));
	await screen.findByText('Nothing here yet');
	await press('vaults-crumb-root');
	await screen.findByText('return-2026.pdf', undefined, LONG);
});

// Names are in the page only while the key is open. A lock that left the
// table on screen would leave them readable to whoever sits down next.
it('takes every name off the page when the vault key is locked', async () => {
	await inNewVault('Family papers');
	await addFile(new File(['x'], 'secret-plan.txt'));

	await press('vaults-lock');
	await screen.findByTestId('vaults-unlock');
	expect(document.body.textContent).not.toContain('secret-plan');
	expect(document.body.textContent).not.toContain('Family papers');
});

it('deletes only after a warning that a vault has no trash', async () => {
	await inNewVault('Work');
	await addFile(new File(['x'], 'old.txt'));
	const id = [...server.items.keys()][0];

	await press(`vaults-menu-${id}`);
	await press(`vaults-menu-${id}-delete`);
	await waitFor(() => expect(screen.queryByText('old.txt')).toBeNull(), LONG);
	const asked = dialogs.opened.at(-1);
	expect(asked?.danger).toBe(true);
	expect(asked?.message).toContain('old.txt');
	expect(asked?.message).toContain('no trash');
	expect(server.items.size).toBe(0);
});

it('keeps the dialog open with the reason when a name cannot be used', async () => {
	await inNewVault('Work');
	dialogs.answers.push('a/b');
	await press('vaults-new-folder');
	await waitFor(() => expect(dialogs.lastError).toContain('without /'));
	expect(server.items.size).toBe(0);
});

it('shows an item whose name does not open as unreadable, with delete as its only action', async () => {
	await inNewVault('Work');
	await addFile(new File(['x'], 'kept.txt'));
	const id = [...server.items.keys()][0];
	// The server hands back a name that was sealed for something else.
	(server.items.get(id) as { enc_meta: string }).enc_meta = server.drives[0].enc_meta;

	await press('vaults-crumb-root');
	await screen.findByTestId(`vaults-unreadable-${id}`, undefined, LONG);
	await press(`vaults-menu-${id}`);
	expect(screen.queryByTestId(`vaults-menu-${id}-delete`)).not.toBeNull();
	expect(screen.queryByTestId(`vaults-menu-${id}-rename`)).toBeNull();
	expect(screen.queryByTestId(`vaults-menu-${id}-download`)).toBeNull();
});
