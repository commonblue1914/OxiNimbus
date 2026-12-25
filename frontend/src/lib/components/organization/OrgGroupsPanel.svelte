<script lang="ts">
	/**
	 * The groups that belong to one organizational unit: create one here,
	 * rename, move to another unit, delete. Who is IN a group is edited on
	 * the Groups page, which this panel links to — one place for members,
	 * not two that drift.
	 *
	 * A group attached to a unit is managed by that unit's administrators;
	 * a group attached to none is organization-wide and only organization
	 * administrators see it (so "Whole organization" is offered to them
	 * alone).
	 */
	import { resolve } from '$app/paths';
	import { setGroupOrgUnit, type OrgUnitDto } from '$lib/api/endpoints/orgUnits';
	import {
		createGroup,
		deleteGroup,
		listGroupsPage,
		renameGroup,
		type GroupItem
	} from '$lib/api/endpoints/groups';
	import ActionMenu, { type ActionMenuItem } from '$lib/components/ActionMenu.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { promptDialog } from '$lib/stores/dialogs.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { onMount } from 'svelte';
	import { unitOptions } from './orgFormat';

	interface Props {
		units: OrgUnitDto[];
		unit: OrgUnitDto;
		isTenantAdmin: boolean;
		onchanged: () => void;
	}

	let { units, unit, isTenantAdmin, onchanged }: Props = $props();

	const PAGE = 50;

	let groups = $state<GroupItem[]>([]);
	let total = $state(0);
	let loading = $state(true);
	let loadingMore = $state(false);
	let failure = $state<string | null>(null);

	const hasMore = $derived(groups.length < total);

	async function load() {
		loading = true;
		failure = null;
		try {
			const page = await listGroupsPage(PAGE, 0, undefined, unit.id);
			groups = page.items;
			total = page.total;
		} catch (e) {
			failure = errorMessage(e);
		} finally {
			loading = false;
		}
	}

	async function loadMore() {
		loadingMore = true;
		try {
			const page = await listGroupsPage(PAGE, groups.length, undefined, unit.id);
			const known = new Set(groups.map((g) => g.id));
			groups = [...groups, ...page.items.filter((g) => !known.has(g.id))];
			total = page.total;
		} catch (e) {
			ui.notify(errorMessage(e), 'error');
		} finally {
			loadingMore = false;
		}
	}

	async function refresh() {
		await load();
		onchanged();
	}

	onMount(() => void load());

	function memberCount(count: number | undefined): string {
		const n = count ?? 0;
		if (n === 0) return t('groups.member_count_zero', 'no members');
		if (n === 1) return t('groups.member_count_one', '1 member');
		return t('groups.member_count_other', { count: n }, '{{count}} members');
	}

	async function onCreate() {
		await promptDialog({
			title: t('organization.group_create_title', { unit: unit.name }, 'New group in {{unit}}'),
			placeholder: t('groups.name_placeholder', 'engineering'),
			confirmText: t('actions.create', 'Create'),
			action: async (name) => {
				if (!name || !name.trim()) return;
				await createGroup(name.trim(), null, unit.id);
				await refresh();
			}
		});
	}

	async function onRename(g: GroupItem) {
		await promptDialog({
			title: t('groups.edit_dialog_title', 'Rename group'),
			defaultValue: g.name,
			selectOnOpen: true,
			confirmText: t('actions.rename', 'Rename'),
			action: async (name) => {
				if (!name || !name.trim() || name.trim() === g.name) return;
				await renameGroup(g.id, name.trim());
				await load();
			}
		});
	}

	async function onDelete(g: GroupItem) {
		await promptDialog({
			title: t('groups.delete_group', 'Delete group'),
			message: t(
				'groups.delete_confirm',
				{ name: g.name },
				'Delete the group "{{name}}"? Type the group name to confirm.'
			),
			placeholder: g.name,
			confirmText: t('actions.delete', 'Delete'),
			action: async (typed) => {
				if (typed === null) return;
				if (typed !== g.name) {
					throw new Error(
						t('groups.delete_confirm_mismatch', 'Type the group name exactly to confirm.')
					);
				}
				await deleteGroup(g.id);
				await refresh();
			}
		});
	}

	// ── Move to another unit ────────────────────────────────────────────

	let moveTarget = $state<GroupItem | null>(null);
	let moveTo = $state('');
	const moveAction = useAsyncAction();
	const moveChoices = $derived(unitOptions(units));

	function openMove(g: GroupItem) {
		moveAction.clearError();
		moveTo = unit.id;
		moveTarget = g;
	}

	async function submitMove() {
		const target = moveTarget;
		if (!target) return;
		const ok = await moveAction.run(async () => {
			await setGroupOrgUnit(target.id, moveTo === '' ? null : moveTo);
		});
		if (ok) {
			moveTarget = null;
			await refresh();
		}
	}

	function actionsFor(g: GroupItem): ActionMenuItem[] {
		return [
			{
				key: 'rename',
				label: t('common.rename', 'Rename'),
				icon: 'pen',
				run: () => void onRename(g)
			},
			{
				key: 'move',
				label: t('organization.group_move', 'Move to another unit'),
				icon: 'exchange-alt',
				run: () => openMove(g)
			},
			{
				key: 'delete',
				label: t('common.delete', 'Delete'),
				icon: 'trash',
				danger: true,
				run: () => void onDelete(g)
			}
		];
	}
</script>

<div class="groups">
	<div class="groups__bar">
		<p class="muted groups__lead">
			{t(
				'organization.groups_lead',
				"Groups of this unit. The unit's administrators manage them and choose their members."
			)}
		</p>
		<a
			class="btn btn-secondary btn-sm"
			href={resolve('/groups')}
			data-testid="org-groups-members-link"
		>
			<Icon name="user-group" />
			{t('organization.groups_members_link', 'Edit members')}
		</a>
		<button
			type="button"
			class="btn btn-primary btn-sm"
			data-testid="org-groups-add-btn"
			onclick={onCreate}>{t('groups.create', 'Create group')}</button
		>
	</div>

	{#if failure}
		<EmptyState icon="exclamation-circle" title={failure} error />
	{:else if loading}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if groups.length === 0}
		<EmptyState
			icon="user-group"
			title={t('organization.groups_empty', 'No groups in this unit yet.')}
		/>
	{:else}
		{#snippet nameCell(g: GroupItem)}
			<span class="groups__name">{g.name}</span>
		{/snippet}
		{#snippet membersCell(g: GroupItem)}
			<span class="muted">{memberCount(g.member_count)}</span>
		{/snippet}
		{#snippet actionsCell(g: GroupItem)}
			<ActionMenu
				items={actionsFor(g)}
				label={t('organization.group_actions', { name: g.name }, 'Actions for {{name}}')}
				testId={`org-group-actions-${g.id}`}
			/>
		{/snippet}

		<DataTable
			variant="org-groups"
			rows={groups}
			rowKey={(g) => g.id}
			rowTestId={(g) => `org-group-${g.id}`}
			testId="org-groups-table"
			columns={[
				{
					area: 'who',
					label: t('organization.col_group', 'Group'),
					cell: nameCell,
					unlabelled: true
				},
				{
					area: 'fact',
					label: t('groups.members', 'Members'),
					cell: membersCell,
					unlabelled: true
				},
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
					onclick={loadMore}
				>
					{loadingMore ? t('common.loading', 'Loading…') : t('common.load_more', 'Load more')}
				</button>
			</div>
		{/if}
	{/if}
</div>

<Modal
	open={moveTarget !== null}
	title={t('organization.group_move', 'Move to another unit')}
	onclose={() => !moveAction.busy && (moveTarget = null)}
>
	{#if moveTarget}
		<div class="section-form">
			<p class="muted">
				{t(
					'organization.group_move_message',
					{ name: moveTarget.name },
					'Choose the unit that manages "{{name}}". Its members and what is shared with it do not change.'
				)}
			</p>
			<label>
				<span>{t('organization.col_unit', 'Unit')}</span>
				<select
					bind:value={moveTo}
					disabled={moveAction.busy}
					data-testid="org-group-move-select"
					onchange={moveAction.clearError}
				>
					{#if isTenantAdmin}
						<option value="">{t('organization.whole_organization', 'Whole organization')}</option>
					{/if}
					{#each moveChoices as o (o.id)}
						<option value={o.id}>{o.label}</option>
					{/each}
				</select>
			</label>
			{#if moveAction.error}
				<p class="form-error" role="alert" data-testid="org-group-move-error">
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
			disabled={moveAction.busy || moveTo === unit.id}
			data-testid="org-group-move-submit"
			onclick={submitMove}>{t('organization.move_confirm', 'Move')}</button
		>
	{/snippet}
</Modal>

<style>
	.groups {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.groups__bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.groups__lead {
		flex: 1 1 16rem;
		margin: 0;
	}

	.groups__name {
		font-weight: var(--weight-semibold);
	}
</style>
