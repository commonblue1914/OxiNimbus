<script lang="ts">
	/**
	 * Vaults: folders whose contents are encrypted in this browser before
	 * they are sent, so the server stores names and files it cannot read.
	 *
	 * The page never sees a key. It asks `lib/vault/vaultFiles.ts`, which
	 * has the vault worker encrypt and open; what is listed here is what
	 * the worker could open. An item it could not open is shown as
	 * unreadable and can only be deleted.
	 *
	 * Names are held in this page's memory only while the vault key is
	 * open: locking (by hand, after 15 idle minutes, or on sign-out) empties
	 * the lists.
	 *
	 * A vault has no trash, no versions, no search and no previews. Delete
	 * is for good, and the confirmation says so.
	 *
	 * A vault can have other people in it (`VaultPeople.svelte`). What this
	 * page offers follows the person's role, as the server enforces it: a
	 * viewer reads, an editor also adds, renames and moves, and only an
	 * owner deletes or changes who is in the vault.
	 * Design: `docs/architecture/vault-drives.md`, `vault-sharing.md`.
	 */
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { ApiError } from '$lib/api/client';
	import ActionMenu, { type ActionMenuItem } from '$lib/components/ActionMenu.svelte';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import type { Column } from '$lib/components/dataTable';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { confirmDialog, promptDialog } from '$lib/stores/dialogs.svelte';
	import { serverConfig } from '$lib/stores/serverConfig.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { vault } from '$lib/stores/vault.svelte';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';
	import { formatBytes } from '$lib/utils/format';
	import { saveBlob } from '$lib/utils/saveBlob';
	import { VaultLockedError } from '$lib/vault/vaultClient';
	import { VaultError } from '$lib/vault/vaultErrors';
	import {
		createFolder,
		createVault,
		deleteEntry,
		downloadFile,
		listFolder,
		listVaults,
		moveEntry,
		renameEntry,
		uploadFile,
		type ClosedVault,
		type Vault,
		type VaultEntry
	} from '$lib/vault/vaultFiles';
	import VaultPeople from './VaultPeople.svelte';

	interface Crumb {
		id: string;
		name: string;
	}

	let loadError = $state<string | null>(null);
	let passphrase = $state('');

	let vaults = $state.raw<Vault[]>([]);
	let closed = $state.raw<ClosedVault[]>([]);
	let vaultsLoading = $state(false);
	let vaultsError = $state<string | null>(null);

	let current = $state.raw<Vault | null>(null);
	/** The folders below the vault's top folder that lead to the one shown. */
	let trail = $state.raw<Crumb[]>([]);
	let entries = $state.raw<VaultEntry[]>([]);
	let entriesLoading = $state(false);
	let entriesError = $state<string | null>(null);

	/** A step on one item that is under way, by item id. */
	let busyId = $state<string | null>(null);
	let progress = $state<{ done: number; total: number; name: string } | null>(null);
	let problem = $state<string | null>(null);
	let fileInput = $state<HTMLInputElement | null>(null);

	let moving = $state.raw<VaultEntry | null>(null);
	let moveTrail = $state.raw<Crumb[]>([]);
	let moveFolders = $state.raw<VaultEntry[]>([]);
	let moveLoading = $state(false);

	let peopleOpen = $state(false);

	const unlocking = useAsyncAction(message);
	const moveAction = useAsyncAction(message);

	const folderId = $derived(trail.at(-1)?.id ?? current?.rootFolderId ?? null);
	const moveTarget = $derived(moveTrail.at(-1)?.id ?? current?.rootFolderId ?? null);
	const canWrite = $derived(current !== null && current.role !== 'viewer');
	const canDelete = $derived(current?.role === 'owner');

	function message(e: unknown): string {
		if (e instanceof VaultLockedError) {
			return t('vaults.err_locked', 'Your vault key is locked. Unlock it and try again.');
		}
		if (e instanceof VaultError) {
			switch (e.code) {
				case 'wrong_secret':
					return t('profile.vault.err_wrong_passphrase', 'That passphrase is not right.');
				case 'invalid_name':
					return t(
						'vaults.err_name',
						'Use a name of 1 to 255 characters without / or \\, and without a space at either end.'
					);
				case 'tampered':
					return t(
						'vaults.err_tampered',
						'What the server stored is not what was put in the vault, so it was not opened. Tell your administrator.'
					);
				case 'unsupported':
					return t(
						'vaults.err_unsupported',
						'This was made by a newer version of OxiNimbus. Reload the page and try again.'
					);
				case 'browser_unsupported':
					return t(
						'profile.vault.err_browser',
						'This browser cannot open a vault key. Use a current version of Firefox, Chrome, Edge or Safari.'
					);
				default:
					return t('profile.vault.err_failed', 'That did not work. Reload the page and try again.');
			}
		}
		if (e instanceof ApiError && e.status === 413) {
			return t(
				'vaults.err_too_large',
				'That file is larger than this server takes into a vault in one piece.'
			);
		}
		if (e instanceof ApiError && e.status === 507) {
			return t('vaults.err_full', 'This vault is full.');
		}
		if (e instanceof ApiError && e.status === 404) {
			return t('vaults.err_gone', 'That is no longer there. Reload the list.');
		}
		if (e instanceof ApiError && e.message.includes('key_version_mismatch')) {
			return t(
				'vaults.err_key_replaced',
				'This vault got a new key while you had it open. Go back to your vaults and open it again.'
			);
		}
		if (e instanceof ApiError && e.status === 403) {
			return t('vaults.err_role', 'You may not do that in this vault.');
		}
		return errorMessage(e);
	}

	/**
	 * The worker can be locked while the store still says open (it was
	 * restarted, or locked from another call). Ask again, so the page shows
	 * the unlock form instead of an error on every click.
	 */
	async function resync(e: unknown) {
		if (e instanceof VaultLockedError && session.user) {
			await vault.load(session.user.id).catch(() => {});
		}
	}

	function forgetLists() {
		vaults = [];
		closed = [];
		current = null;
		trail = [];
		entries = [];
		moving = null;
		peopleOpen = false;
		problem = null;
		progress = null;
	}

	function closedMessage(c: ClosedVault): string {
		switch (c.problem) {
			case 'key_changed':
				return t(
					'vaults.closed_key_changed',
					'The server now gives a different key for the person who shared it than the one this browser saw before. Talk to them and tell your administrator.'
				);
			case 'sharer_gone':
				return t(
					'vaults.closed_sharer_gone',
					'The person who shared it has no vault key any more, so their copy cannot be checked. Ask an owner of the vault to give you the key again.'
				);
			case 'unsupported':
				return message(new VaultError('unsupported'));
			default:
				return message(new VaultError('tampered'));
		}
	}

	async function loadVaults() {
		vaultsLoading = true;
		vaultsError = null;
		try {
			const listed = await listVaults();
			vaults = listed.open;
			closed = listed.closed;
		} catch (e) {
			vaultsError = message(e);
			await resync(e);
		} finally {
			vaultsLoading = false;
		}
	}

	async function loadEntries() {
		const inVault = current;
		const inFolder = folderId;
		if (!inVault || !inFolder) return;
		entriesLoading = true;
		entriesError = null;
		try {
			const listed = await listFolder(inVault, inFolder);
			// The person may have gone elsewhere while the names were opened.
			if (current === inVault && folderId === inFolder) entries = listed;
		} catch (e) {
			if (current === inVault && folderId === inFolder) {
				entries = [];
				entriesError = message(e);
			}
			await resync(e);
		} finally {
			entriesLoading = false;
		}
	}

	async function load() {
		loadError = null;
		try {
			if (!session.loaded) await session.load();
			if (session.user) await vault.load(session.user.id);
		} catch (e) {
			loadError = errorMessage(e);
		}
	}

	onMount(load);

	// Open: read the list. Closed again: drop every name this page holds.
	$effect(() => {
		if (vault.state === 'unlocked') void loadVaults();
		else forgetLists();
	});

	async function unlock(event: SubmitEvent) {
		event.preventDefault();
		const secret = passphrase;
		const ok = await unlocking.run(() => vault.unlock(secret));
		if (ok) passphrase = '';
	}

	function openVault(v: Vault) {
		current = v;
		trail = [];
		entries = [];
		problem = null;
		void loadEntries();
	}

	function goTo(depth: number) {
		trail = trail.slice(0, depth);
		entries = [];
		problem = null;
		void loadEntries();
	}

	function leaveVault() {
		current = null;
		trail = [];
		entries = [];
		problem = null;
		void loadVaults();
	}

	function openFolder(e: VaultEntry) {
		if (e.name === null) return;
		trail = [...trail, { id: e.id, name: e.name }];
		entries = [];
		problem = null;
		void loadEntries();
	}

	async function newVault() {
		await promptDialog({
			title: t('vaults.new_title', 'New vault'),
			message: t(
				'vaults.new_message',
				'Give the vault a name. Only you, and people you add to it later, can read the name and what is in the vault.'
			),
			placeholder: t('vaults.name_placeholder', 'Name'),
			confirmText: t('vaults.create', 'Create vault'),
			action: async (name) => {
				try {
					const made = await createVault(name.trim());
					vaults = [...vaults, made];
				} catch (e) {
					await resync(e);
					throw new Error(message(e), { cause: e });
				}
			}
		});
	}

	async function newFolder() {
		const inVault = current;
		const inFolder = folderId;
		if (!inVault || !inFolder) return;
		await promptDialog({
			title: t('vaults.new_folder_title', 'New folder'),
			placeholder: t('vaults.name_placeholder', 'Name'),
			confirmText: t('vaults.create_folder', 'Create folder'),
			action: async (name) => {
				try {
					await createFolder(inVault, inFolder, name.trim());
				} catch (e) {
					await resync(e);
					throw new Error(message(e), { cause: e });
				}
				await loadEntries();
			}
		});
	}

	async function upload(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const files = [...(input.files ?? [])];
		input.value = '';
		const inVault = current;
		const inFolder = folderId;
		if (!inVault || !inFolder || files.length === 0) return;
		problem = null;
		const failed: string[] = [];
		let lastError: unknown = null;
		for (const [i, file] of files.entries()) {
			progress = { done: i, total: files.length, name: file.name };
			try {
				await uploadFile(inVault, inFolder, file);
			} catch (e) {
				failed.push(file.name);
				lastError = e;
				if (e instanceof VaultLockedError) break;
			}
		}
		progress = null;
		if (lastError) {
			problem = t(
				'vaults.upload_failed',
				{ names: failed.join(', '), reason: message(lastError) },
				'Not added: {{names}}. {{reason}}'
			);
			await resync(lastError);
		}
		await loadEntries();
	}

	async function download(e: VaultEntry) {
		const inVault = current;
		if (!inVault || e.name === null) return;
		busyId = e.id;
		problem = null;
		try {
			saveBlob(await downloadFile(inVault, e), e.name);
		} catch (err) {
			problem = message(err);
			await resync(err);
		} finally {
			busyId = null;
		}
	}

	async function rename(e: VaultEntry) {
		const inVault = current;
		if (!inVault || e.name === null) return;
		await promptDialog({
			title: t('vaults.rename_title', 'Rename'),
			defaultValue: e.name,
			selectOnOpen: e.kind === 'file' ? 'name' : true,
			confirmText: t('vaults.rename', 'Rename'),
			action: async (name) => {
				try {
					await renameEntry(inVault, e, name.trim());
				} catch (err) {
					await resync(err);
					throw new Error(message(err), { cause: err });
				}
				await loadEntries();
			}
		});
	}

	async function remove(e: VaultEntry) {
		const label = e.name ?? t('vaults.unreadable', 'Unreadable item');
		await confirmDialog({
			title:
				e.kind === 'folder'
					? t('vaults.delete_folder_title', 'Delete this folder for good?')
					: t('vaults.delete_file_title', 'Delete this file for good?'),
			message:
				e.kind === 'folder'
					? t(
							'vaults.delete_folder_message',
							{ name: label },
							'"{{name}}" and everything in it will be deleted. A vault has no trash, so this cannot be undone.'
						)
					: t(
							'vaults.delete_file_message',
							{ name: label },
							'"{{name}}" will be deleted. A vault has no trash, so this cannot be undone.'
						),
			confirmText: t('vaults.delete_confirm', 'Delete for good'),
			danger: true,
			action: async () => {
				try {
					await deleteEntry(e);
				} catch (err) {
					throw new Error(message(err), { cause: err });
				}
				await loadEntries();
			}
		});
	}

	async function loadMoveFolders() {
		const inVault = current;
		const target = moveTarget;
		if (!inVault || !target) return;
		moveLoading = true;
		try {
			const listed = await listFolder(inVault, target);
			// A folder cannot go into itself, so it is not offered.
			moveFolders = listed.filter(
				(f) => f.kind === 'folder' && f.name !== null && f.id !== moving?.id
			);
		} catch {
			moveFolders = [];
		} finally {
			moveLoading = false;
		}
	}

	function startMove(e: VaultEntry) {
		moving = e;
		moveTrail = [...trail];
		moveFolders = [];
		moveAction.clearError();
		void loadMoveFolders();
	}

	function moveInto(depth: number, next?: VaultEntry) {
		moveTrail =
			next && next.name !== null
				? [...moveTrail, { id: next.id, name: next.name }]
				: moveTrail.slice(0, depth);
		moveFolders = [];
		void loadMoveFolders();
	}

	async function finishMove() {
		const inVault = current;
		const item = moving;
		const target = moveTarget;
		if (!inVault || !item || !target) return;
		const ok = await moveAction.run(() => moveEntry(inVault, item, target));
		if (ok) {
			moving = null;
			await loadEntries();
		}
	}

	function menuFor(e: VaultEntry): ActionMenuItem[] {
		const items: ActionMenuItem[] = [];
		if (e.name !== null) {
			if (e.kind === 'file') {
				items.push({
					key: 'download',
					label: t('vaults.download', 'Download'),
					icon: 'download',
					run: () => void download(e)
				});
			}
		}
		if (e.name !== null && canWrite) {
			items.push(
				{
					key: 'rename',
					label: t('vaults.rename', 'Rename'),
					icon: 'pen',
					run: () => void rename(e)
				},
				{
					key: 'move',
					label: t('vaults.move', 'Move'),
					icon: 'folder',
					run: () => startMove(e)
				}
			);
		}
		// Only an owner deletes: there is no trash to take a mistake back from.
		if (canDelete) {
			items.push({
				key: 'delete',
				label: t('vaults.delete', 'Delete'),
				icon: 'trash',
				danger: true,
				run: () => void remove(e)
			});
		}
		return items;
	}

	const vaultColumns: Column<Vault>[] = $derived([
		{ area: 'name', label: t('vaults.col_name', 'Name'), cell: vaultNameCell },
		{ area: 'used', label: t('vaults.col_used', 'Used'), cell: vaultUsedCell },
		{ area: 'created', label: t('vaults.col_created', 'Created'), cell: vaultCreatedCell }
	]);

	const entryColumns: Column<VaultEntry>[] = $derived([
		{ area: 'name', label: t('vaults.col_name', 'Name'), cell: entryNameCell },
		{ area: 'size', label: t('vaults.col_size', 'Size'), cell: entrySizeCell },
		{ area: 'changed', label: t('vaults.col_changed', 'Changed'), cell: entryChangedCell },
		{
			area: 'actions',
			label: t('vaults.col_actions', 'Actions'),
			unlabelled: true,
			cell: entryActionsCell
		}
	]);
</script>

<svelte:head><title>{t('vaults.title', 'Vaults')} · OxiNimbus</title></svelte:head>

{#snippet vaultNameCell(v: Vault)}
	<button
		type="button"
		class="vaults__link"
		data-testid="vaults-open-{v.driveId}"
		onclick={() => openVault(v)}
	>
		<Icon name="lock" />
		<span>{v.name ?? t('vaults.unreadable_vault', 'Unreadable name')}</span>
	</button>
	{#if v.role !== 'owner'}
		<span class="section-cell__sub" data-testid="vaults-shared-{v.driveId}">
			{v.role === 'viewer'
				? t('vaults.shared_viewer', 'Shared with you. You can read.')
				: t('vaults.shared_editor', 'Shared with you. You can add and change.')}
		</span>
	{:else if v.rotationDue}
		<span class="section-cell__sub" data-testid="vaults-due-{v.driveId}">
			{t('vaults.due_short', 'Needs a new key: open it and look under People.')}
		</span>
	{/if}
{/snippet}

{#snippet vaultUsedCell(v: Vault)}
	{v.quotaBytes === null
		? formatBytes(v.usedBytes)
		: t(
				'vaults.used_of',
				{ used: formatBytes(v.usedBytes), quota: formatBytes(v.quotaBytes) },
				'{{used}} of {{quota}}'
			)}
{/snippet}

{#snippet vaultCreatedCell(v: Vault)}
	{formatDate(v.createdAt)}
{/snippet}

{#snippet entryNameCell(e: VaultEntry)}
	{#if e.name === null}
		<span class="vaults__unreadable" data-testid="vaults-unreadable-{e.id}">
			<Icon name="lock" />
			<span>
				{t('vaults.unreadable', 'Unreadable item')}
				<span class="section-cell__sub">
					{t(
						'vaults.unreadable_hint',
						'Its name does not open with this vault’s key. It can only be deleted.'
					)}
				</span>
			</span>
		</span>
	{:else if e.kind === 'folder'}
		<button
			type="button"
			class="vaults__link"
			data-testid="vaults-folder-{e.id}"
			onclick={() => openFolder(e)}
		>
			<Icon name="folder" />
			<span>{e.name}</span>
		</button>
	{:else}
		<button
			type="button"
			class="vaults__link"
			data-testid="vaults-file-{e.id}"
			disabled={busyId === e.id}
			title={t('vaults.download', 'Download')}
			onclick={() => void download(e)}
		>
			<Icon name="file" />
			<span>{e.name}</span>
		</button>
	{/if}
{/snippet}

{#snippet entrySizeCell(e: VaultEntry)}
	{e.kind === 'file' && e.size !== null ? formatBytes(e.size) : ''}
{/snippet}

{#snippet entryChangedCell(e: VaultEntry)}
	{formatDate(e.modified ?? e.createdAt)}
{/snippet}

{#snippet entryActionsCell(e: VaultEntry)}
	{@const items = menuFor(e)}
	{#if items.length > 0}
		<ActionMenu
			{items}
			label={t(
				'vaults.actions_for',
				{ name: e.name ?? t('vaults.unreadable', 'Unreadable item') },
				'Actions for {{name}}'
			)}
			testId="vaults-menu-{e.id}"
		/>
	{/if}
{/snippet}

<ContentSection title={t('vaults.title', 'Vaults')}>
	{#snippet actions()}
		{#if vault.state === 'unlocked'}
			<Button small icon="lock" data-testid="vaults-lock" onclick={() => void vault.lock()}>
				{t('vaults.lock', 'Lock')}
			</Button>
		{/if}
	{/snippet}

	{#if loadError}
		<div class="section-card">
			<p class="section-result section-result--error" role="alert" data-testid="vaults-load-error">
				{loadError}
			</p>
			<div class="section-card__actions">
				<Button small data-testid="vaults-retry" onclick={load}>
					{t('common.retry', 'Try Again')}
				</Button>
			</div>
		</div>
	{:else if vault.state === 'off' || (vault.state === 'unknown' && !serverConfig.features.vaults)}
		<div data-testid="vaults-off">
			<EmptyState
				icon="lock"
				title={t('vaults.off_title', 'Vaults are not available here')}
				hint={t('vaults.off_hint', 'Ask your administrator if you need one.')}
			/>
		</div>
	{:else if vault.state === 'unknown'}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if vault.state === 'none'}
		<div class="section-card" data-testid="vaults-no-key">
			<h2>{t('vaults.no_key_title', 'Set up your vault key first')}</h2>
			<p class="muted">
				{t(
					'vaults.no_key_hint',
					'A vault is a folder that is encrypted in your browser before anything is sent. The server stores names and files it cannot read. You need a vault key, with a passphrase and a recovery phrase that only you hold.'
				)}
			</p>
			<div class="section-card__actions">
				<a class="btn btn-primary" href={resolve('/profile/vault')} data-testid="vaults-setup-link">
					{t('vaults.no_key_action', 'Set up vault key')}
				</a>
			</div>
		</div>
	{:else if vault.state === 'locked'}
		<form class="section-card vaults__unlock" data-testid="vaults-unlock" onsubmit={unlock}>
			<h2>{t('vaults.unlock_title', 'Unlock your vaults')}</h2>
			<p class="muted">
				{t(
					'vaults.unlock_hint',
					'Type your vault passphrase. It stays in this browser and is never sent to the server.'
				)}
			</p>
			<label class="vaults__field">
				<span>{t('vaults.passphrase', 'Vault passphrase')}</span>
				<input
					type="password"
					autocomplete="off"
					bind:value={passphrase}
					disabled={unlocking.busy}
					oninput={unlocking.clearError}
					aria-invalid={unlocking.error ? 'true' : undefined}
					data-testid="vaults-passphrase"
				/>
			</label>
			{#if unlocking.error}
				<p class="section-result section-result--error" role="alert" data-testid="vaults-error">
					{unlocking.error}
				</p>
			{/if}
			{#if unlocking.busy}
				<p class="section-cell__sub" role="status">
					{t('profile.vault.working', 'Working. This takes a few seconds.')}
				</p>
			{/if}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={unlocking.busy || passphrase.length === 0}
					data-testid="vaults-unlock-submit"
				>
					{t('vaults.unlock', 'Unlock')}
				</Button>
				<a href={resolve('/profile/vault')} data-testid="vaults-forgot-link">
					{t('vaults.forgot', 'Forgot your passphrase?')}
				</a>
			</div>
		</form>
	{:else if !current}
		<p class="muted vaults__lead">
			{t(
				'vaults.lead',
				'What you put in a vault is encrypted in this browser before it is sent. The server, and whoever runs it, cannot read the files or their names.'
			)}
		</p>
		<div class="section-card" data-testid="vaults-list">
			<div class="vaults__bar">
				<h2>{t('vaults.your_vaults', 'Your vaults')}</h2>
				<Button
					variant="primary"
					small
					icon="plus"
					data-testid="vaults-new"
					onclick={() => void newVault()}
				>
					{t('vaults.new', 'New vault')}
				</Button>
			</div>
			{#if vaultsError}
				<p class="section-result section-result--error" role="alert" data-testid="vaults-error">
					{vaultsError}
				</p>
				<div class="section-card__actions">
					<Button small onclick={() => void loadVaults()} data-testid="vaults-list-retry">
						{t('common.retry', 'Try Again')}
					</Button>
				</div>
			{:else if vaultsLoading && vaults.length === 0}
				<p class="muted">{t('common.loading', 'Loading…')}</p>
			{:else if vaults.length === 0 && closed.length === 0}
				<EmptyState
					icon="lock"
					title={t('vaults.empty_title', 'No vaults yet')}
					hint={t(
						'vaults.empty_hint',
						'Create one to keep files that only you, and people you add, can read.'
					)}
				/>
			{:else}
				{#if vaults.length > 0}
					<DataTable
						variant="vaults"
						columns={vaultColumns}
						rows={vaults}
						rowKey={(v) => v.driveId}
						testId="vaults-table"
					/>
				{/if}
				{#each closed as c (c.driveId)}
					<p
						class="section-result section-result--error"
						role="alert"
						data-testid="vaults-closed-{c.driveId}"
					>
						{t(
							'vaults.closed',
							{ date: formatDate(c.createdAt) },
							'A vault created on {{date}} could not be opened with your key.'
						)}
						{closedMessage(c)}
					</p>
				{/each}
			{/if}
		</div>
	{:else}
		<nav class="vaults__crumbs" aria-label={t('vaults.path', 'Path')} data-testid="vaults-crumbs">
			<button
				type="button"
				class="vaults__crumb"
				data-testid="vaults-crumb-all"
				onclick={leaveVault}
			>
				{t('vaults.title', 'Vaults')}
			</button>
			<Icon name="chevron-right" />
			<button
				type="button"
				class="vaults__crumb"
				aria-current={trail.length === 0 ? 'page' : undefined}
				data-testid="vaults-crumb-root"
				onclick={() => goTo(0)}
			>
				{current.name ?? t('vaults.unreadable_vault', 'Unreadable name')}
			</button>
			{#each trail as crumb, i (crumb.id)}
				<Icon name="chevron-right" />
				<button
					type="button"
					class="vaults__crumb"
					aria-current={i === trail.length - 1 ? 'page' : undefined}
					onclick={() => goTo(i + 1)}
				>
					{crumb.name}
				</button>
			{/each}
		</nav>

		<div class="section-card" data-testid="vaults-folder">
			<div class="vaults__bar">
				<div class="vaults__tools">
					{#if canWrite}
						<Button
							variant="primary"
							small
							icon="plus"
							disabled={progress !== null}
							data-testid="vaults-upload"
							onclick={() => fileInput?.click()}
						>
							{t('vaults.add_files', 'Add files')}
						</Button>
						<Button
							small
							icon="folder-plus"
							disabled={progress !== null}
							data-testid="vaults-new-folder"
							onclick={() => void newFolder()}
						>
							{t('vaults.new_folder', 'New folder')}
						</Button>
					{/if}
					<Button
						small
						icon="users"
						data-testid="vaults-people"
						onclick={() => (peopleOpen = true)}
					>
						{t('vaults.people.open', 'People')}
					</Button>
				</div>
				<input
					bind:this={fileInput}
					type="file"
					multiple
					hidden
					data-testid="vaults-file-input"
					onchange={upload}
				/>
			</div>

			{#if current.rotationDue}
				<p class="section-result section-result--warn" role="status" data-testid="vaults-due">
					{current.role === 'owner'
						? t(
								'vaults.due_owner',
								'Somebody who had this vault’s key is no longer in it. Open People and change the key.'
							)
						: t(
								'vaults.due_member',
								'Somebody who had this vault’s key is no longer in it. An owner should change the key.'
							)}
				</p>
			{/if}
			{#if progress}
				<p class="section-cell__sub" role="status" data-testid="vaults-progress">
					{t(
						'vaults.progress',
						{ n: progress.done + 1, total: progress.total, name: progress.name },
						'Encrypting and sending {{n}} of {{total}}: {{name}}'
					)}
				</p>
			{/if}
			{#if problem}
				<p class="section-result section-result--error" role="alert" data-testid="vaults-problem">
					{problem}
				</p>
			{/if}

			{#if entriesError}
				<p class="section-result section-result--error" role="alert" data-testid="vaults-error">
					{entriesError}
				</p>
				<div class="section-card__actions">
					<Button small onclick={() => void loadEntries()} data-testid="vaults-folder-retry">
						{t('common.retry', 'Try Again')}
					</Button>
				</div>
			{:else if entriesLoading && entries.length === 0}
				<p class="muted">{t('common.loading', 'Loading…')}</p>
			{:else if entries.length === 0}
				<EmptyState
					icon="folder"
					title={t('vaults.folder_empty_title', 'Nothing here yet')}
					hint={canWrite
						? t('vaults.folder_empty_hint', 'Add files or make a folder.')
						: t('vaults.folder_empty_viewer', 'Nobody has put anything in here.')}
				/>
			{:else}
				<DataTable
					variant="vault-items"
					columns={entryColumns}
					rows={entries}
					rowKey={(e) => e.id}
					rowTestId={(e) => `vaults-row-${e.id}`}
					testId="vaults-items"
				/>
			{/if}
			<p class="section-cell__sub vaults__note">
				{t(
					'vaults.note',
					'A vault has no trash, no earlier versions, no search and no previews: the server cannot read what is in it.'
				)}
			</p>
		</div>
	{/if}
</ContentSection>

<Modal
	open={moving !== null}
	title={t('vaults.move_title', { name: moving?.name ?? '' }, 'Move "{{name}}"')}
	onclose={() => {
		if (!moveAction.busy) moving = null;
	}}
>
	<nav class="vaults__crumbs" aria-label={t('vaults.path', 'Path')}>
		<button type="button" class="vaults__crumb" onclick={() => moveInto(0)}>
			{current?.name ?? t('vaults.unreadable_vault', 'Unreadable name')}
		</button>
		{#each moveTrail as crumb, i (crumb.id)}
			<Icon name="chevron-right" />
			<button type="button" class="vaults__crumb" onclick={() => moveInto(i + 1)}>
				{crumb.name}
			</button>
		{/each}
	</nav>
	{#if moveLoading}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if moveFolders.length === 0}
		<p class="muted">{t('vaults.move_no_folders', 'No folders in here.')}</p>
	{:else}
		<ul class="vaults__picker">
			{#each moveFolders as f (f.id)}
				<li>
					<button
						type="button"
						class="vaults__link"
						data-testid="vaults-move-into-{f.id}"
						onclick={() => moveInto(0, f)}
					>
						<Icon name="folder" />
						<span>{f.name}</span>
					</button>
				</li>
			{/each}
		</ul>
	{/if}
	{#if moveAction.error}
		<p class="section-result section-result--error" role="alert" data-testid="vaults-move-error">
			{moveAction.error}
		</p>
	{/if}
	{#snippet footer()}
		<Button disabled={moveAction.busy} onclick={() => (moving = null)}>
			{t('common.cancel', 'Cancel')}
		</Button>
		<Button
			variant="primary"
			disabled={moveAction.busy || moveTarget === moving?.parentId}
			data-testid="vaults-move-here"
			onclick={() => void finishMove()}
		>
			{t('vaults.move_here', 'Move here')}
		</Button>
	{/snippet}
</Modal>

<VaultPeople
	vault={current}
	open={peopleOpen && current !== null}
	onclose={() => (peopleOpen = false)}
	onkey={(keyVersion) => {
		if (current) current = { ...current, keyVersion, rotationDue: false };
	}}
	onleft={() => {
		// Off the list at once, not when the server has answered again.
		const left = current?.driveId;
		vaults = vaults.filter((v) => v.driveId !== left);
		peopleOpen = false;
		leaveVault();
	}}
/>

<style>
	.vaults__lead {
		margin: 0;
	}

	.vaults__bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.vaults__bar h2 {
		margin: 0;
	}

	.vaults__tools {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.vaults__unlock {
		max-width: 32rem;
	}

	.vaults__field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.vaults__crumbs {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-1);
	}

	.vaults__crumb,
	.vaults__link {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-width: 0;
		padding: var(--space-1);
		border: 0;
		background: none;
		color: var(--color-accent);
		font: inherit;
		text-align: start;
		cursor: pointer;
		overflow-wrap: anywhere;
	}

	.vaults__crumb[aria-current='page'] {
		color: var(--color-text);
		font-weight: 600;
	}

	.vaults__link:disabled {
		cursor: progress;
		opacity: 0.6;
	}

	.vaults__unreadable {
		display: inline-flex;
		align-items: flex-start;
		gap: var(--space-2);
		color: var(--color-text-muted);
	}

	.vaults__picker {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.vaults__note {
		margin: var(--space-3) 0 0;
	}
</style>
