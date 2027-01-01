<script lang="ts">
	/**
	 * The people of one organizational unit (or of none), and what the
	 * caller may do to each: move, switch off and on, set storage, sign
	 * out, and add a person.
	 *
	 * Rendered by `routes/organization`. It is its own component because
	 * the page shows it per selected unit and remounts it on selection
	 * (`{#key}`), which keeps the list, the search box and every open
	 * dialog from leaking between units.
	 *
	 * **The server decides, the row only reflects it.** Each person comes
	 * with `can_manage`; a row without it has no menu. Whatever is offered
	 * can still be refused (a cap, a successor outside the caller's units),
	 * and every refusal is shown in the dialog that asked, never as a toast
	 * behind it (`docs/architecture/ui-conventions.md`).
	 */
	import {
		confirmOrgUser,
		createOrgUser,
		listOrgUsers,
		moveOrgUser,
		setOrgUserActive,
		setOrgUserQuota,
		signOutOrgUser,
		unitPathLabel,
		type CreatedOrgUnitUserDto,
		type OrgUnitDto,
		type OrgUnitUserDto
	} from '$lib/api/endpoints/orgUnits';
	import ActionMenu, { type ActionMenuItem } from '$lib/components/ActionMenu.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import QuotaEditor from '$lib/components/QuotaEditor.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog } from '$lib/stores/dialogs.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { formatBytes } from '$lib/utils/format';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { coarseTimeAgo } from '$lib/utils/time';
	import { onMount } from 'svelte';
	import OrgPersonPicker from './OrgPersonPicker.svelte';
	import { personLabel, storageLabel, unitOptions, usagePercent } from './orgFormat';

	interface Props {
		/** Every unit the caller can see (for names and move targets). */
		units: OrgUnitDto[];
		/** The unit shown; `null` lists the people in no unit. */
		unit: OrgUnitDto | null;
		isTenantAdmin: boolean;
		/** Counts changed: the page reloads its tree. */
		onchanged: () => void;
	}

	let { units, unit, isTenantAdmin, onchanged }: Props = $props();

	const PAGE = 50;
	const GB = 1024 ** 3;

	let people = $state<OrgUnitUserDto[]>([]);
	let total = $state(0);
	let loading = $state(true);
	let loadingMore = $state(false);
	let failure = $state<string | null>(null);
	let search = $state('');
	let includeBelow = $state(false);
	let searchTimer: ReturnType<typeof setTimeout> | null = null;
	// A slow first page must not overwrite a newer search's answer.
	const loads = latestRequest();

	const hasMore = $derived(people.length < total);
	const hasChildren = $derived((unit?.child_count ?? 0) > 0);
	const unlimited = $derived(t('organization.unlimited', 'Unlimited'));

	function query(offset: number) {
		return unit
			? { unitId: unit.id, includeBelow, q: search, limit: PAGE, offset }
			: { unassigned: true, q: search, limit: PAGE, offset };
	}

	async function load() {
		const ctl = loads.next();
		loading = true;
		failure = null;
		try {
			const page = await listOrgUsers(query(0));
			if (!loads.isCurrent(ctl)) return;
			people = page.users;
			total = page.total;
		} catch (e) {
			if (!loads.isCurrent(ctl)) return;
			failure = errorMessage(e);
		} finally {
			if (loads.isCurrent(ctl)) loading = false;
		}
	}

	async function loadMore() {
		const ctl = loads.next();
		loadingMore = true;
		try {
			const page = await listOrgUsers(query(people.length));
			if (!loads.isCurrent(ctl)) return;
			const known = new Set(people.map((p) => p.id));
			people = [...people, ...page.users.filter((p) => !known.has(p.id))];
			total = page.total;
		} catch (e) {
			if (loads.isCurrent(ctl)) ui.notify(errorMessage(e), 'error');
		} finally {
			loadingMore = false;
		}
	}

	function onSearch() {
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = setTimeout(() => void load(), 250);
	}

	/** Put the server's answer for one person back in the list. */
	function replace(updated: OrgUnitUserDto) {
		people = people.map((p) => (p.id === updated.id ? updated : p));
	}

	async function refresh() {
		await load();
		onchanged();
	}

	// Once per mount: the page remounts this panel when the unit changes,
	// and the search box and the sub-units toggle reload explicitly.
	onMount(() => void load());

	// ── Row menu ────────────────────────────────────────────────────────

	function actionsFor(p: OrgUnitUserDto): ActionMenuItem[] {
		const items: ActionMenuItem[] = [];
		if (isTenantAdmin && p.awaiting_confirmation) {
			items.push({
				key: 'confirm',
				label: t('organization.person_confirm', 'Confirm account'),
				icon: 'check-circle',
				run: () => void confirmAccount(p)
			});
		}
		items.push(
			{
				key: 'move',
				label: t('organization.person_move', 'Move to another unit'),
				icon: 'exchange-alt',
				run: () => openMove(p)
			},
			{
				key: 'quota',
				label: t('organization.person_storage', 'Set storage'),
				icon: 'hdd',
				run: () => openQuota(p)
			},
			{
				key: 'signout',
				label: t('organization.person_sign_out', 'Sign out everywhere'),
				icon: 'sign-out-alt',
				run: () => void confirmSignOut(p)
			}
		);
		if (p.active) {
			items.push({
				key: 'off',
				label: t('organization.person_turn_off', 'Turn account off'),
				icon: 'user-xmark',
				danger: true,
				run: () => openTurnOff(p)
			});
		} else {
			items.push({
				key: 'on',
				label: t('organization.person_turn_on', 'Turn account on'),
				icon: 'check-circle',
				run: () => void confirmTurnOn(p)
			});
		}
		return items;
	}

	// ── Sign out, turn on (confirm only: nothing typed to lose) ─────────

	async function confirmSignOut(p: OrgUnitUserDto) {
		await confirmDialog({
			title: t('organization.sign_out_title', 'Sign out everywhere'),
			message: t(
				'organization.sign_out_message',
				{ name: personLabel(p) },
				'{{name}} will be signed out of every browser and device, and has to sign in again.'
			),
			confirmText: t('organization.sign_out_confirm', 'Sign out'),
			action: async () => {
				await signOutOrgUser(p.id);
				ui.notify(
					t('organization.signed_out', { name: personLabel(p) }, '{{name}} was signed out.'),
					'success'
				);
			}
		});
	}

	/** Organization administrators only: vouch for the person and address. */
	async function confirmAccount(p: OrgUnitUserDto) {
		await confirmDialog({
			title: t('organization.confirm_title', 'Confirm account'),
			message: t(
				'organization.confirm_message',
				{ name: personLabel(p), email: p.email },
				'Confirm that {{name}} is a real member of your organization and that {{email}} is their own address. Unit administrators can then add them to groups, which can give access to files.'
			),
			confirmText: t('organization.confirm_confirm', 'Confirm'),
			action: async () => {
				replace(await confirmOrgUser(p.id));
				ui.notify(
					t('organization.person_confirmed', { name: personLabel(p) }, '{{name}} was confirmed.'),
					'success'
				);
			}
		});
	}

	async function confirmTurnOn(p: OrgUnitUserDto) {
		await confirmDialog({
			title: t('organization.turn_on_title', 'Turn account on'),
			message: t(
				'organization.turn_on_message',
				{ name: personLabel(p) },
				'{{name}} can sign in again. Files that were handed to someone else stay with them.'
			),
			confirmText: t('organization.turn_on_confirm', 'Turn on'),
			action: async () => {
				replace(await setOrgUserActive(p.id, true));
			}
		});
	}

	// ── Turn off: who looks after the files ─────────────────────────────

	let offTarget = $state<OrgUnitUserDto | null>(null);
	let successor = $state<OrgUnitUserDto | null>(null);
	const offAction = useAsyncAction();
	const myId = $derived(session.user?.id ?? '');

	function openTurnOff(p: OrgUnitUserDto) {
		successor = null;
		offAction.clearError();
		offTarget = p;
	}

	async function submitTurnOff() {
		const target = offTarget;
		if (!target) return;
		const ok = await offAction.run(async () => {
			if (!isTenantAdmin && !successor) {
				throw new Error(
					t(
						'organization.successor_required',
						'Choose who looks after their files while the account is off.'
					)
				);
			}
			replace(await setOrgUserActive(target.id, false, successor?.id));
		});
		if (ok) offTarget = null;
	}

	// ── Move ────────────────────────────────────────────────────────────

	let moveTarget = $state<OrgUnitUserDto | null>(null);
	let moveTo = $state('');
	const moveAction = useAsyncAction();
	const moveChoices = $derived(unitOptions(units));

	function openMove(p: OrgUnitUserDto) {
		moveAction.clearError();
		moveTo = p.org_unit_id ?? moveChoices[0]?.id ?? '';
		moveTarget = p;
	}

	async function submitMove() {
		const target = moveTarget;
		if (!target) return;
		const ok = await moveAction.run(async () => {
			await moveOrgUser(target.id, moveTo === '' ? null : moveTo);
		});
		if (ok) {
			moveTarget = null;
			await refresh();
		}
	}

	// ── Storage ─────────────────────────────────────────────────────────

	let quotaTarget = $state<OrgUnitUserDto | null>(null);
	let quotaBusy = $state(false);
	let quotaError = $state<string | null>(null);

	/** The cap in force where this person sits, if any. */
	function capFor(p: OrgUnitUserDto | null): number | null {
		if (!p?.org_unit_id) return null;
		return units.find((u) => u.id === p.org_unit_id)?.effective_max_quota_bytes ?? null;
	}

	const quotaHint = $derived.by(() => {
		const cap = capFor(quotaTarget);
		if (cap && !isTenantAdmin) {
			return t(
				'organization.storage_cap_hint',
				{ cap: formatBytes(cap) },
				'Up to {{cap}} in this unit. Unlimited is not available.'
			);
		}
		return undefined;
	});

	function openQuota(p: OrgUnitUserDto) {
		quotaError = null;
		quotaTarget = p;
	}

	async function saveQuota(result: { unlimited: boolean; bytes: number }) {
		const target = quotaTarget;
		if (!target) return;
		quotaBusy = true;
		quotaError = null;
		try {
			replace(await setOrgUserQuota(target.id, result.unlimited ? 0 : result.bytes));
			quotaTarget = null;
		} catch (e) {
			quotaError = errorMessage(e);
		} finally {
			quotaBusy = false;
		}
	}

	// ── Add a person ────────────────────────────────────────────────────

	let createOpen = $state(false);
	// `quotaGb` is bound to a number input: a number, or nothing when the
	// field is empty (never a string).
	interface PersonDraft {
		username: string;
		email: string;
		password: string;
		quotaGb: number | null | undefined;
	}
	const emptyDraft = (): PersonDraft => ({ username: '', email: '', password: '', quotaGb: null });
	let draft = $state<PersonDraft>(emptyDraft());
	const createAction = useAsyncAction();

	const defaultStorage = $derived(
		unit?.effective_default_quota_bytes
			? formatBytes(unit.effective_default_quota_bytes)
			: t('organization.server_default', "the server's default")
	);

	function openCreate() {
		draft = emptyDraft();
		createAction.clearError();
		createOpen = true;
	}

	/** Say what really happened to the invitation, not what was planned. */
	function notifyInvitation(created: CreatedOrgUnitUserDto) {
		const email = created.email;
		if (created.invitation === 'sent') {
			ui.notify(
				t(
					'organization.invitation_sent',
					{ email },
					'Account created. A sign-in link was sent to {{email}}.'
				),
				'success'
			);
		} else if (created.invitation === 'failed') {
			ui.notify(
				t(
					'organization.invitation_failed',
					{ email },
					'Account created, but the email to {{email}} could not be sent. They can ask for a sign-in link on the sign-in page.'
				),
				'error'
			);
		} else if (created.invitation === 'unavailable') {
			ui.notify(
				t(
					'organization.invitation_unavailable',
					'Account created, but this server does not offer sign-in by email. An organization administrator has to set a password before they can sign in.'
				),
				'error'
			);
		}
	}

	async function submitCreate(e: Event) {
		e.preventDefault();
		const target = unit;
		if (!target) return;
		const ok = await createAction.run(async () => {
			const gb = draft.quotaGb ?? null;
			if (gb !== null && (!Number.isFinite(gb) || gb < 0)) {
				throw new Error(t('organization.storage_invalid', 'Enter storage as a number of GB.'));
			}
			const created = await createOrgUser(target.id, {
				username: draft.username.trim(),
				email: draft.email.trim() || null,
				// A unit administrator may not set the password: the server
				// refuses it and emails the person a sign-in link.
				password: isTenantAdmin ? draft.password : '',
				quota_bytes: gb === null ? null : Math.round(gb * GB)
			});
			notifyInvitation(created);
		});
		if (ok) {
			createOpen = false;
			await refresh();
		}
	}
</script>

<div class="people">
	<div class="people__bar">
		<label class="section-filter">
			<span class="visually-hidden">{t('organization.people_search', 'Search people')}</span>
			<input
				type="text"
				placeholder={t('organization.people_search', 'Search people')}
				bind:value={search}
				data-testid="org-people-search"
				oninput={onSearch}
			/>
		</label>
		{#if unit && hasChildren}
			<label class="section-toggle">
				<input
					type="checkbox"
					bind:checked={includeBelow}
					data-testid="org-people-include-below"
					onchange={() => void load()}
				/>
				{t('organization.include_below', 'Include sub-units')}
			</label>
		{/if}
		{#if unit}
			<button
				type="button"
				class="btn btn-primary btn-sm people__add"
				data-testid="org-people-add-btn"
				onclick={openCreate}>{t('organization.person_add', 'Add person')}</button
			>
		{/if}
	</div>

	{#if failure}
		<EmptyState icon="exclamation-circle" title={failure} error />
	{:else if loading}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if people.length === 0}
		<EmptyState
			icon="users"
			title={search.trim()
				? t('organization.people_none_match', 'Nobody matches.')
				: unit
					? t('organization.people_empty', 'Nobody is in this unit yet.')
					: t('organization.unassigned_empty', 'Everyone is in a unit.')}
		/>
	{:else}
		{#snippet whoCell(p: OrgUnitUserDto)}
			<div class="who">
				<span class="who__name">
					{personLabel(p)}
					{#if p.id === myId}
						<span class="section-chip section-chip--self">{t('admin.you_badge', 'you')}</span>
					{/if}
					{#if p.administers.length > 0}
						<span
							class="section-chip section-chip--admin"
							title={p.administers.map((id) => unitPathLabel(units, id) || '…').join(', ')}
							>{t('organization.unit_admin_badge', 'Unit admin')}</span
						>
					{/if}
					{#if p.role === 'admin' || p.role === 'owner'}
						<span class="section-chip section-chip--owner"
							>{t('organization.org_admin_badge', 'Organization admin')}</span
						>
					{/if}
				</span>
				<span class="muted">{p.email}</span>
			</div>
		{/snippet}

		{#snippet statusCell(p: OrgUnitUserDto)}
			<span class="section-chip section-chip--{p.active ? 'active' : 'inactive'}">
				{p.active ? t('admin.active', 'Active') : t('admin.inactive', 'Inactive')}
			</span>
			{#if p.awaiting_confirmation}
				<span
					class="section-chip section-chip--inactive"
					data-testid={`org-person-unconfirmed-${p.id}`}
					title={t(
						'organization.awaiting_confirmation_hint',
						'Created by a unit administrator. An organization administrator has to confirm this account before unit administrators can add it to a group.'
					)}>{t('organization.awaiting_confirmation_badge', 'Not confirmed')}</span
				>
			{/if}
		{/snippet}

		{#snippet unitCell(p: OrgUnitUserDto)}
			<span class="muted">{p.org_unit_id ? unitPathLabel(units, p.org_unit_id) : '—'}</span>
		{/snippet}

		{#snippet quotaCell(p: OrgUnitUserDto)}
			{@const pct = usagePercent(p)}
			<div class="quota">
				<div class="quota__bar">
					<div
						class="quota__fill"
						class:quota__fill--warn={pct > 70}
						class:quota__fill--danger={pct > 90}
						style:width="{pct}%"
					></div>
				</div>
				<span class="muted">
					{formatBytes(p.storage_used_bytes)} / {storageLabel(p.storage_quota_bytes, unlimited)}
				</span>
			</div>
		{/snippet}

		{#snippet lastCell(p: OrgUnitUserDto)}
			<span class="muted"
				>{p.last_login_at ? coarseTimeAgo(p.last_login_at) : t('time.never', 'Never')}</span
			>
		{/snippet}

		{#snippet actionsCell(p: OrgUnitUserDto)}
			{#if p.can_manage}
				<ActionMenu
					items={actionsFor(p)}
					label={t('admin.user_actions', { name: personLabel(p) }, 'Actions for {{name}}')}
					testId={`org-person-actions-${p.id}`}
				/>
			{/if}
		{/snippet}

		<DataTable
			variant="org-people"
			rows={people}
			rowKey={(p) => p.id}
			rowTestId={(p) => `org-person-${p.id}`}
			testId="org-people-table"
			columns={[
				{
					area: 'who',
					label: t('organization.col_person', 'Person'),
					cell: whoCell,
					unlabelled: true
				},
				{ area: 'status', label: t('admin.status', 'Status'), cell: statusCell },
				...(includeBelow && unit
					? [{ area: 'unit', label: t('organization.col_unit', 'Unit'), cell: unitCell }]
					: []),
				{ area: 'quota', label: t('organization.col_storage', 'Storage'), cell: quotaCell },
				{ area: 'last', label: t('organization.col_last_sign_in', 'Last sign-in'), cell: lastCell },
				{
					area: 'actions',
					label: t('organization.col_actions', 'Actions'),
					cell: actionsCell,
					unlabelled: true
				}
			]}
		/>

		{#if hasMore}
			<div class="section-pager">
				<button
					type="button"
					class="btn btn-secondary btn-sm"
					disabled={loadingMore}
					data-testid="org-people-more-btn"
					onclick={loadMore}
				>
					{loadingMore ? t('common.loading', 'Loading…') : t('common.load_more', 'Load more')}
				</button>
			</div>
		{/if}
	{/if}
</div>

<!-- Add a person -->
<Modal
	open={createOpen}
	title={t('organization.person_add_title', { unit: unit?.name ?? '' }, 'Add a person to {{unit}}')}
	onclose={() => !createAction.busy && (createOpen = false)}
>
	<form
		id="org-person-create-form"
		class="section-form"
		data-testid="org-person-create-form"
		onsubmit={submitCreate}
	>
		<label>
			<span>{t('admin.username', 'Username')}</span>
			<input
				type="text"
				required
				autocomplete="off"
				bind:value={draft.username}
				disabled={createAction.busy}
				data-testid="org-person-create-username"
				oninput={createAction.clearError}
			/>
		</label>
		<label>
			<span
				>{t('admin.email', 'Email')}{isTenantAdmin
					? ` (${t('common.optional', 'optional')})`
					: ''}</span
			>
			<input
				type="email"
				required={!isTenantAdmin}
				autocomplete="off"
				bind:value={draft.email}
				disabled={createAction.busy}
				data-testid="org-person-create-email"
				oninput={createAction.clearError}
			/>
		</label>
		{#if isTenantAdmin}
			<!-- A full (tenant) administrator may set a first password. A unit
			     administrator may not — the server refuses it — so the field is
			     hidden for them and the person is invited to set their own, which
			     keeps the administrator from holding a credential into the
			     account (0.1.0 security-check fix). -->
			<label>
				<span>{t('organization.first_password', 'First password')}</span>
				<input
					type="password"
					required
					autocomplete="new-password"
					bind:value={draft.password}
					disabled={createAction.busy}
					data-testid="org-person-create-password"
					oninput={createAction.clearError}
				/>
			</label>
		{:else}
			<p class="muted" data-testid="org-person-create-invite-note">
				{t(
					'organization.create_sets_own_password',
					'They are emailed a link to sign in and can then set their own password. An organization administrator confirms the account before it can join groups.'
				)}
			</p>
		{/if}
		<label>
			<span
				>{t('organization.storage_gb', 'Storage (GB)')} ({t('common.optional', 'optional')})</span
			>
			<input
				type="number"
				min="0"
				step="0.1"
				bind:value={draft.quotaGb}
				disabled={createAction.busy}
				data-testid="org-person-create-quota"
				oninput={createAction.clearError}
			/>
			<span class="muted"
				>{t(
					'organization.storage_default_hint',
					{ amount: defaultStorage },
					'Leave empty for {{amount}}.'
				)}</span
			>
		</label>
		{#if createAction.error}
			<p class="form-error" role="alert" data-testid="org-person-create-error">
				{createAction.error}
			</p>
		{/if}
	</form>
	{#snippet footer()}
		<button
			type="button"
			class="btn btn-secondary"
			disabled={createAction.busy}
			onclick={() => (createOpen = false)}>{t('common.cancel', 'Cancel')}</button
		>
		<button
			type="submit"
			form="org-person-create-form"
			class="btn btn-primary"
			disabled={createAction.busy}
			data-testid="org-person-create-submit"
		>
			{createAction.busy
				? t('common.saving', 'Saving…')
				: t('organization.person_add', 'Add person')}
		</button>
	{/snippet}
</Modal>

<!-- Move to another unit -->
<Modal
	open={moveTarget !== null}
	title={t('organization.person_move', 'Move to another unit')}
	onclose={() => !moveAction.busy && (moveTarget = null)}
>
	{#if moveTarget}
		<div class="section-form">
			<p class="muted">
				{t(
					'organization.person_move_message',
					{ name: personLabel(moveTarget) },
					'Choose the unit for {{name}}. Their files and sharing do not change.'
				)}
			</p>
			<label>
				<span>{t('organization.col_unit', 'Unit')}</span>
				<select
					bind:value={moveTo}
					disabled={moveAction.busy}
					data-testid="org-person-move-select"
					onchange={moveAction.clearError}
				>
					{#if isTenantAdmin}
						<option value="">{t('organization.no_unit', 'No unit')}</option>
					{/if}
					{#each moveChoices as o (o.id)}
						<option value={o.id}>{o.label}</option>
					{/each}
				</select>
			</label>
			{#if moveAction.error}
				<p class="form-error" role="alert" data-testid="org-person-move-error">
					{moveAction.error}
				</p>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<button
			type="button"
			class="btn btn-secondary"
			disabled={moveAction.busy}
			onclick={() => (moveTarget = null)}>{t('common.cancel', 'Cancel')}</button
		>
		<button
			type="button"
			class="btn btn-primary"
			disabled={moveAction.busy || moveTo === (moveTarget?.org_unit_id ?? '')}
			data-testid="org-person-move-submit"
			onclick={submitMove}>{t('organization.move_confirm', 'Move')}</button
		>
	{/snippet}
</Modal>

<!-- Turn an account off -->
<Modal
	open={offTarget !== null}
	title={t('organization.person_turn_off', 'Turn account off')}
	onclose={() => !offAction.busy && (offTarget = null)}
>
	{#if offTarget}
		<div class="section-form">
			<p>
				{t(
					'organization.turn_off_message',
					{ name: personLabel(offTarget) },
					'{{name}} will not be able to sign in. Nothing is deleted.'
				)}
			</p>
			<div class="people__field">
				<span class="people__field-label"
					>{t('organization.successor_label', 'Who looks after their files meanwhile?')}</span
				>
				<OrgPersonPicker
					bind:value={successor}
					exclude={[offTarget.id, ...(isTenantAdmin ? [] : [myId])]}
					disabled={offAction.busy}
					testId="org-successor-picker"
					onchange={offAction.clearError}
				/>
				<span class="muted">
					{isTenantAdmin
						? t(
								'organization.successor_hint_admin',
								'Leave empty to look after them yourself, as in the admin panel.'
							)
						: t(
								'organization.successor_hint',
								'Someone in your units, other than you. Administering a unit never gives you its files.'
							)}
				</span>
			</div>
			{#if offAction.error}
				<p class="form-error" role="alert" data-testid="org-turn-off-error">{offAction.error}</p>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<button
			type="button"
			class="btn btn-secondary"
			disabled={offAction.busy}
			onclick={() => (offTarget = null)}>{t('common.cancel', 'Cancel')}</button
		>
		<button
			type="button"
			class="btn btn-danger"
			disabled={offAction.busy}
			data-testid="org-turn-off-submit"
			onclick={submitTurnOff}>{t('organization.turn_off_confirm', 'Turn off')}</button
		>
	{/snippet}
</Modal>

<QuotaEditor
	open={quotaTarget !== null}
	title={t('organization.person_storage', 'Set storage')}
	subjectName={quotaTarget ? personLabel(quotaTarget) : ''}
	initialBytes={quotaTarget?.storage_quota_bytes ?? 0}
	busy={quotaBusy}
	error={quotaError}
	zeroHint={quotaHint}
	testIdPrefix="org-person-quota"
	onclose={() => (quotaTarget = null)}
	onsave={saveQuota}
/>

<style>
	.people {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.people__bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-3);
	}

	.people__add {
		margin-inline-start: auto;
	}

	.people__field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.people__field-label {
		font-size: var(--text-sm);
		color: var(--color-text-secondary);
	}

	.who {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}

	.who__name {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-1);
		font-weight: var(--weight-semibold);
	}

	.quota {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-width: 8rem;
	}

	.quota__bar {
		height: 0.375rem;
		border-radius: var(--radius-full);
		background: var(--color-bg-muted);
		overflow: hidden;
	}

	.quota__fill {
		height: 100%;
		background: var(--color-accent);
	}

	.quota__fill--warn {
		background: var(--color-warning-text);
	}

	.quota__fill--danger {
		background: var(--color-error-text);
	}

	.visually-hidden {
		position: absolute;
		width: 1px;
		height: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
</style>
