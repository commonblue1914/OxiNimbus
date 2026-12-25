<script lang="ts">
	/**
	 * Who administers one organizational unit, and (for whoever manages
	 * the unit from above) appointing and removing them.
	 *
	 * A unit's own administrators see this list but cannot change it:
	 * nobody appoints their own peers. `unit.managed_from_above` is the
	 * server's answer to "may I", so the controls follow it and the note
	 * says why when they are absent.
	 */
	import {
		addOrgUnitAdmin,
		listOrgUnitAdmins,
		removeOrgUnitAdmin,
		type OrgUnitAdminDto,
		type OrgUnitDto,
		type OrgUnitUserDto
	} from '$lib/api/endpoints/orgUnits';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { coarseTimeAgo } from '$lib/utils/time';
	import { onMount } from 'svelte';
	import OrgPersonPicker from './OrgPersonPicker.svelte';
	import { personLabel } from './orgFormat';

	interface Props {
		unit: OrgUnitDto;
		onchanged: () => void;
	}

	let { unit, onchanged }: Props = $props();

	let admins = $state<OrgUnitAdminDto[]>([]);
	let loading = $state(true);
	let failure = $state<string | null>(null);
	let candidate = $state<OrgUnitUserDto | null>(null);
	const appoint = useAsyncAction();

	const canChange = $derived(unit.managed_from_above);

	async function load() {
		loading = true;
		failure = null;
		try {
			admins = await listOrgUnitAdmins(unit.id);
		} catch (e) {
			failure = errorMessage(e);
		} finally {
			loading = false;
		}
	}

	onMount(() => void load());

	async function submitAppoint() {
		const person = candidate;
		if (!person) return;
		const ok = await appoint.run(async () => {
			admins = await addOrgUnitAdmin(unit.id, person.id);
		});
		if (ok) {
			candidate = null;
			onchanged();
		}
	}

	async function remove(a: OrgUnitAdminDto) {
		try {
			await removeOrgUnitAdmin(unit.id, a.user_id);
			admins = admins.filter((x) => x.user_id !== a.user_id);
			onchanged();
		} catch (e) {
			ui.notify(errorMessage(e), 'error');
		}
	}
</script>

<div class="admins">
	<p class="muted admins__lead">
		{t(
			'organization.admins_lead',
			"Administrators of this unit manage its people, groups and sub-units, and everything below. They get no access to anyone's files."
		)}
	</p>

	{#if canChange}
		<div class="admins__add">
			<div class="admins__picker">
				<OrgPersonPicker
					bind:value={candidate}
					exclude={admins.map((a) => a.user_id)}
					accept={(u) => u.can_manage}
					disabled={appoint.busy}
					placeholder={t('organization.admins_search', 'Search for a person to appoint…')}
					testId="org-admin-picker"
					onchange={appoint.clearError}
				/>
			</div>
			<button
				type="button"
				class="btn btn-primary btn-sm"
				disabled={!candidate || appoint.busy}
				data-testid="org-admin-add-btn"
				onclick={submitAppoint}>{t('organization.admins_appoint', 'Appoint')}</button
			>
		</div>
		{#if appoint.error}
			<p class="form-error" role="alert" data-testid="org-admin-add-error">{appoint.error}</p>
		{/if}
	{:else}
		<p class="section-subcard muted" data-testid="org-admins-readonly-note">
			{t(
				'organization.admins_from_above',
				'You administer this unit yourself, so its administrators are chosen one level up: by the unit above, or by an organization administrator.'
			)}
		</p>
	{/if}

	{#if failure}
		<p class="form-error" role="alert">{failure}</p>
	{:else if loading}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if admins.length === 0}
		<p class="muted" data-testid="org-admins-empty">
			{t('organization.admins_empty', 'Nobody is appointed here. The unit is managed from above.')}
		</p>
	{:else}
		{#snippet whoCell(a: OrgUnitAdminDto)}
			<div class="admins__who">
				<span class="admins__name">{personLabel(a)}</span>
				<span class="muted">{a.email}</span>
			</div>
		{/snippet}
		{#snippet sinceCell(a: OrgUnitAdminDto)}
			<span class="muted">{coarseTimeAgo(a.granted_at)}</span>
		{/snippet}
		{#snippet actionsCell(a: OrgUnitAdminDto)}
			{#if canChange}
				<ConfirmButton
					class="btn btn-secondary btn-sm"
					data-testid={`org-admin-remove-${a.user_id}`}
					onconfirm={() => void remove(a)}>{t('common.remove', 'Remove')}</ConfirmButton
				>
			{/if}
		{/snippet}

		<DataTable
			variant="org-admins"
			rows={admins}
			rowKey={(a) => a.user_id}
			rowTestId={(a) => `org-admin-${a.user_id}`}
			testId="org-admins-table"
			columns={[
				{
					area: 'who',
					label: t('organization.col_person', 'Person'),
					cell: whoCell,
					unlabelled: true
				},
				{ area: 'fact', label: t('organization.col_appointed', 'Appointed'), cell: sinceCell },
				{
					area: 'actions',
					label: t('organization.col_actions', 'Actions'),
					cell: actionsCell,
					unlabelled: true
				}
			]}
		/>
	{/if}
</div>

<style>
	.admins {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.admins__lead {
		margin: 0;
	}

	.admins__add {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		gap: var(--space-2);
	}

	.admins__picker {
		flex: 1 1 16rem;
		min-width: 0;
	}

	.admins__who {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}

	.admins__name {
		font-weight: var(--weight-semibold);
	}
</style>
