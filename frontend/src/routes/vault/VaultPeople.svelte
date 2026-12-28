<script lang="ts">
	/**
	 * Who is in a vault, and for an owner: add a person, change what they
	 * may do, take them out, replace the key.
	 *
	 * Taking somebody out is not a row deleted on the server. They know the
	 * vault's key, so the owner's browser makes a new one for those who
	 * stay, and the server swaps key and list in one step
	 * (`replaceKey`). The confirmation says what that does not undo.
	 *
	 * The server names each person's public key. Nothing is wrapped to a
	 * key before `checkPerson` has compared it with the one seen before,
	 * and the security number lets two people check the first one
	 * themselves. Design: `docs/architecture/vault-sharing.md`.
	 */
	import { untrack } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import type { VaultMemberDto } from '$lib/api/endpoints/vaultDrives';
	import { searchRecipients, type Recipient } from '$lib/api/endpoints/recipients';
	import Button from '$lib/components/Button.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog } from '$lib/stores/dialogs.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { VaultLockedError } from '$lib/vault/vaultClient';
	import { VaultError } from '$lib/vault/vaultErrors';
	import type { Vault } from '$lib/vault/vaultFiles';
	import {
		addMember,
		changeRole,
		checkPerson,
		leaveVault,
		listMembers,
		ownSecurityNumber,
		PersonHasNoKeyError,
		PersonKeyChangedError,
		replaceKey,
		VAULT_ROLES,
		type VaultRole
	} from '$lib/vault/vaultPeople';

	interface Props {
		vault: Vault | null;
		open: boolean;
		onclose: () => void;
		/** The vault has a new key: later writes name this version. */
		onkey: (keyVersion: number) => void;
		/** The signed-in person is no longer in the vault. */
		onleft: () => void;
	}

	let { vault, open, onclose, onkey, onleft }: Props = $props();

	let members = $state.raw<VaultMemberDto[]>([]);
	let rotationDue = $state(false);
	let loading = $state(false);
	let note = $state<string | null>(null);

	let query = $state('');
	let found = $state.raw<Recipient[]>([]);
	let picked = $state.raw<Recipient | null>(null);
	let newRole = $state<VaultRole>('editor');
	let searchRun = 0;

	/** Whose security number is shown: a member's id, or `own`. */
	let numberOf = $state<string | null>(null);
	let number = $state<string | null>(null);

	const action = useAsyncAction(message);

	const ownId = $derived(session.user?.id ?? '');
	const isOwner = $derived(vault?.role === 'owner');

	function roleLabel(role: string): string {
		switch (role) {
			case 'owner':
				return t('vaults.people.role_owner', 'Owner');
			case 'editor':
				return t('vaults.people.role_editor', 'Can add and change');
			default:
				return t('vaults.people.role_viewer', 'Can read');
		}
	}

	function message(e: unknown): string {
		if (e instanceof VaultLockedError) {
			return t('vaults.err_locked', 'Your vault key is locked. Unlock it and try again.');
		}
		if (e instanceof PersonHasNoKeyError) {
			return t(
				'vaults.people.err_no_key',
				'This person has not set up a vault key yet. Ask them to set one up under Profile, Vault key, and add them after that.'
			);
		}
		if (e instanceof PersonKeyChangedError) {
			return t(
				'vaults.people.err_key_changed',
				{ name: e.username },
				'The server now gives a different key for {{name}} than the one this browser saw before, so nothing was sent. Talk to {{name}} and tell your administrator.'
			);
		}
		if (e instanceof VaultError) {
			return e.code === 'tampered'
				? t(
						'vaults.people.err_bad_key',
						'The key the server gave for this person does not hold together, so nothing was sent. Tell your administrator.'
					)
				: t('profile.vault.err_failed', 'That did not work. Reload the page and try again.');
		}
		if (e instanceof ApiError) {
			const said = e.message;
			if (said.includes('key_version_mismatch') || said.includes('wraps_do_not_match_members')) {
				return t(
					'vaults.people.err_stale',
					'The vault changed while this was open. Close this, open the vault again and try once more.'
				);
			}
			if (said.includes('last_owner')) {
				return t(
					'vaults.people.err_last_owner',
					'A vault needs an owner. Make somebody else an owner first.'
				);
			}
			if (said.includes('no_key_set')) {
				return t(
					'vaults.people.err_no_key',
					'This person has not set up a vault key yet. Ask them to set one up under Profile, Vault key, and add them after that.'
				);
			}
			if (said.includes('not_an_internal_user')) {
				return t(
					'vaults.people.err_guest',
					'Only people with an account in your organization can be in a vault.'
				);
			}
			if (said.includes('too_many_members')) {
				return t('vaults.people.err_too_many', 'A vault takes up to 200 people.');
			}
			if (said.includes('caller_has_no_key')) {
				return t(
					'vaults.people.err_no_own_key',
					'You do not hold this vault’s current key, so you cannot change who is in it. Ask another owner to give you the key.'
				);
			}
			if (e.status === 404 || e.status === 403) {
				return t('vaults.people.err_gone', 'You are no longer in this vault, or it is gone.');
			}
		}
		return errorMessage(e);
	}

	async function load() {
		if (!vault) return;
		loading = true;
		try {
			const listed = await listMembers(vault.driveId);
			members = listed.members;
			rotationDue = listed.rotationDue;
		} finally {
			loading = false;
		}
	}

	// Opened, or opened for another vault: start clean. Only those two are
	// watched; an error set later must not start this again and wipe itself.
	$effect(() => {
		if (!open || !vault?.driveId) return;
		untrack(() => {
			members = [];
			note = null;
			query = '';
			found = [];
			picked = null;
			numberOf = null;
			number = null;
			action.clearError();
			void action.run(load);
		});
	});

	async function search() {
		picked = null;
		const run = ++searchRun;
		const text = query;
		if (text.trim().length < 2) {
			found = [];
			return;
		}
		try {
			const listed = await searchRecipients(text);
			// People only: a vault key is wrapped to one person's key.
			if (run === searchRun) {
				found = listed.filter((r) => r.type === 'user' && !members.some((m) => m.user_id === r.id));
			}
		} catch {
			if (run === searchRun) found = [];
		}
	}

	async function add() {
		const inVault = vault;
		const person = picked;
		if (!inVault || !person) return;
		const ok = await action.run(async () => {
			const checked = await addMember(inVault.driveId, person.id, newRole);
			note = checked.firstMeeting
				? t(
						'vaults.people.added_first',
						{ name: person.label },
						'{{name}} was added. This is the first time your key meets theirs: compare security numbers with them to be sure nobody stands in between.'
					)
				: t('vaults.people.added', { name: person.label }, '{{name}} was added.');
			await load();
		});
		if (ok) {
			query = '';
			found = [];
			picked = null;
		}
	}

	/** Hands the key to somebody who is listed without it. */
	async function giveKey(m: VaultMemberDto) {
		const inVault = vault;
		if (!inVault) return;
		await action.run(async () => {
			await addMember(inVault.driveId, m.user_id, m.role as VaultRole);
			note = t('vaults.people.key_given', { name: m.username }, '{{name}} now has the key.');
			await load();
		});
	}

	async function setRole(m: VaultMemberDto, role: string) {
		const inVault = vault;
		if (!inVault || role === m.role) return;
		await action.run(async () => {
			try {
				await changeRole(inVault.driveId, m.user_id, role as VaultRole);
			} finally {
				// Also after a refusal, so the select shows what holds.
				await load();
			}
		});
	}

	async function changeKey(remove?: VaultMemberDto) {
		const inVault = vault;
		if (!inVault) return;
		if (inVault.name === null) {
			note = null;
			await action.run(async () => {
				throw new VaultError('tampered', 'vault name does not open');
			});
			return;
		}
		const name = inVault.name;
		await confirmDialog({
			title: remove
				? t('vaults.people.remove_title', { name: remove.username }, 'Take {{name}} out?')
				: t('vaults.people.rekey_title', 'Change this vault’s key?'),
			message: remove
				? t(
						'vaults.people.remove_message',
						{ name: remove.username },
						'{{name}} loses access, and the vault gets a new key that they never had. What they already read or saved elsewhere stays with them.'
					)
				: t(
						'vaults.people.rekey_message',
						'The vault gets a new key for the people who are in it now. Everything in it stays readable for them.'
					),
			confirmText: remove
				? t('vaults.people.remove_confirm', 'Take out')
				: t('vaults.people.rekey_confirm', 'Change key'),
			danger: remove !== undefined,
			action: async () => {
				try {
					const done = await replaceKey(inVault.driveId, name, remove?.user_id);
					onkey(done.keyVersion);
					note =
						done.withoutKey.length > 0
							? t(
									'vaults.people.rekey_without',
									{ names: done.withoutKey.map((m) => m.username).join(', ') },
									'The key was changed. These people have no vault key any more and could not be given the new one: {{names}}.'
								)
							: remove
								? t(
										'vaults.people.removed',
										{ name: remove.username },
										'{{name}} was taken out and the key was changed.'
									)
								: t('vaults.people.rekeyed', 'The key was changed.');
				} catch (e) {
					throw new Error(message(e), { cause: e });
				}
				await load();
			}
		});
	}

	async function leave() {
		const inVault = vault;
		if (!inVault) return;
		await confirmDialog({
			title: t('vaults.people.leave_title', 'Leave this vault?'),
			message: t(
				'vaults.people.leave_message',
				'You will no longer see this vault or what is in it. An owner can add you again.'
			),
			confirmText: t('vaults.people.leave_confirm', 'Leave'),
			danger: true,
			action: async () => {
				try {
					await leaveVault(inVault.driveId);
				} catch (e) {
					throw new Error(message(e), { cause: e });
				}
				onleft();
			}
		});
	}

	async function showNumber(of: string) {
		if (numberOf === of) {
			numberOf = null;
			number = null;
			return;
		}
		numberOf = null;
		number = null;
		await action.run(async () => {
			number = of === ownId ? await ownSecurityNumber() : (await checkPerson(of)).securityNumber;
			numberOf = of;
		});
	}
</script>

<Modal
	{open}
	size="lg"
	title={t(
		'vaults.people.title',
		{ name: vault?.name ?? t('vaults.unreadable_vault', 'Unreadable name') },
		'People in "{{name}}"'
	)}
	onclose={() => {
		if (!action.busy) onclose();
	}}
>
	<div class="vault-people" data-testid="vault-people">
		{#if rotationDue}
			<div class="section-result section-result--warn" role="status" data-testid="vault-people-due">
				<p>
					{isOwner
						? t(
								'vaults.people.due_owner',
								'Somebody who had this vault’s key is no longer in it. Change the key, so that what is added from now on stays closed to them.'
							)
						: t(
								'vaults.people.due_member',
								'Somebody who had this vault’s key is no longer in it. An owner should change the key.'
							)}
				</p>
				{#if isOwner}
					<Button
						small
						variant="primary"
						disabled={action.busy}
						data-testid="vault-people-rekey"
						onclick={() => void changeKey()}
					>
						{t('vaults.people.rekey_confirm', 'Change key')}
					</Button>
				{/if}
			</div>
		{/if}

		{#if loading && members.length === 0}
			<p class="muted">{t('common.loading', 'Loading…')}</p>
		{/if}

		<ul class="vault-people__list">
			{#each members as m (m.user_id)}
				<li class="vault-people__row" data-testid="vault-people-row-{m.user_id}">
					<div class="vault-people__who">
						<span class="vault-people__name">
							{m.username}
							{#if m.user_id === ownId}
								<span class="section-cell__sub">{t('vaults.people.you', '(you)')}</span>
							{/if}
						</span>
						{#if !m.has_key}
							<span class="section-cell__sub" data-testid="vault-people-nokey-{m.user_id}">
								{t(
									'vaults.people.no_key',
									'Has no copy of the key yet and cannot open anything until an owner gives it.'
								)}
							</span>
						{/if}
					</div>
					<div class="vault-people__tools">
						{#if isOwner && m.user_id !== ownId}
							<select
								class="vault-people__role"
								aria-label={t(
									'vaults.people.role_for',
									{ name: m.username },
									'What {{name}} may do'
								)}
								value={m.role}
								disabled={action.busy}
								data-testid="vault-people-role-{m.user_id}"
								onchange={(e) => void setRole(m, e.currentTarget.value)}
							>
								{#each VAULT_ROLES as role (role)}
									<option value={role}>{roleLabel(role)}</option>
								{/each}
							</select>
						{:else}
							<span class="vault-people__role-text">{roleLabel(m.role)}</span>
						{/if}
						{#if isOwner && !m.has_key && m.user_id !== ownId}
							<Button
								small
								disabled={action.busy}
								data-testid="vault-people-give-{m.user_id}"
								onclick={() => void giveKey(m)}
							>
								{t('vaults.people.give_key', 'Give key')}
							</Button>
						{/if}
						<Button
							small
							disabled={action.busy}
							data-testid="vault-people-number-{m.user_id}"
							onclick={() => void showNumber(m.user_id)}
						>
							{t('vaults.people.number', 'Security number')}
						</Button>
						{#if isOwner && m.user_id !== ownId}
							<Button
								small
								variant="danger"
								disabled={action.busy}
								data-testid="vault-people-remove-{m.user_id}"
								onclick={() => void changeKey(m)}
							>
								{t('vaults.people.remove', 'Take out')}
							</Button>
						{/if}
					</div>
					{#if numberOf === m.user_id && number}
						<div class="vault-people__number" data-testid="vault-people-number-shown">
							<code>{number}</code>
							<p class="section-cell__sub">
								{m.user_id === ownId
									? t(
											'vaults.people.number_own_hint',
											'This is your number. Somebody who adds you sees the same digits next to your name if nobody stands in between.'
										)
									: t(
											'vaults.people.number_hint',
											{ name: m.username },
											'Ask {{name}}, in person or on a call, to open this list and read out their own number. If the digits are the same, the key is theirs.'
										)}
							</p>
						</div>
					{/if}
				</li>
			{/each}
		</ul>

		{#if isOwner}
			<form
				class="vault-people__add"
				data-testid="vault-people-add"
				onsubmit={(e) => {
					e.preventDefault();
					void add();
				}}
			>
				<h3>{t('vaults.people.add_title', 'Add a person')}</h3>
				<p class="section-cell__sub">
					{t(
						'vaults.people.add_hint',
						'They need an account here and a vault key of their own. Groups, guests and links cannot be added to a vault.'
					)}
				</p>
				<div class="vault-people__add-row">
					<input
						type="search"
						placeholder={t('vaults.people.search', 'Name or email')}
						aria-label={t('vaults.people.search', 'Name or email')}
						bind:value={query}
						disabled={action.busy}
						oninput={() => void search()}
						data-testid="vault-people-search"
					/>
					<select
						aria-label={t('vaults.people.role_new', 'What they may do')}
						bind:value={newRole}
						disabled={action.busy}
						data-testid="vault-people-new-role"
					>
						{#each VAULT_ROLES as role (role)}
							<option value={role}>{roleLabel(role)}</option>
						{/each}
					</select>
					<Button
						variant="primary"
						type="submit"
						disabled={action.busy || picked === null}
						data-testid="vault-people-add-submit"
					>
						{t('vaults.people.add', 'Add')}
					</Button>
				</div>
				{#if found.length > 0 && picked === null}
					<ul class="vault-people__found">
						{#each found as r (r.id)}
							<li>
								<button
									type="button"
									class="vault-people__pick"
									data-testid="vault-people-pick-{r.id}"
									onclick={() => {
										picked = r;
										query = r.label;
									}}
								>
									<span>{r.label}</span>
									{#if r.sublabel}<span class="section-cell__sub">{r.sublabel}</span>{/if}
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			</form>
		{/if}

		{#if action.busy}
			<p class="section-cell__sub" role="status">
				{t('vaults.people.working', 'Working…')}
			</p>
		{/if}
		{#if note}
			<p class="section-result section-result--ok" role="status" data-testid="vault-people-note">
				{note}
			</p>
		{/if}
		{#if action.error}
			<p class="section-result section-result--error" role="alert" data-testid="vault-people-error">
				{action.error}
			</p>
		{/if}
	</div>
	{#snippet footer()}
		<Button
			variant="danger"
			disabled={action.busy}
			data-testid="vault-people-leave"
			onclick={() => void leave()}
		>
			{t('vaults.people.leave', 'Leave vault')}
		</Button>
		<Button disabled={action.busy} data-testid="vault-people-close" onclick={onclose}>
			{t('common.close', 'Close')}
		</Button>
	{/snippet}
</Modal>

<style>
	.vault-people {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		container-type: inline-size;
	}

	.vault-people__list,
	.vault-people__found {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.vault-people__row {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding-bottom: var(--space-2);
		border-bottom: 1px solid var(--color-border);
	}

	.vault-people__who {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}

	.vault-people__name {
		font-weight: 600;
		overflow-wrap: anywhere;
	}

	.vault-people__tools,
	.vault-people__add-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.vault-people__role {
		padding: var(--space-1) var(--space-2);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-input);
		color: var(--color-text);
		font: inherit;
	}

	.vault-people__role-text {
		color: var(--color-text-muted);
	}

	.vault-people__number code {
		display: block;
		font-size: 1.1em;
		letter-spacing: 0.05em;
		overflow-wrap: anywhere;
	}

	.vault-people__add {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.vault-people__add h3 {
		margin: 0;
	}

	.vault-people__add-row input {
		flex: 1 1 12rem;
		min-width: 0;
	}

	.vault-people__pick {
		display: flex;
		flex-direction: column;
		width: 100%;
		padding: var(--space-2);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-text);
		font: inherit;
		text-align: start;
		cursor: pointer;
	}

	@container (min-width: 40rem) {
		.vault-people__row {
			flex-flow: row wrap;
			align-items: center;
			justify-content: space-between;
		}

		.vault-people__number {
			flex-basis: 100%;
		}
	}
</style>
