<script lang="ts">
	/**
	 * `/organization`: the organization's units, and for each one its
	 * people, groups, administrators and storage limits.
	 *
	 * Open to organization administrators and to unit administrators. A
	 * unit administrator's tree starts at their own units: everything the
	 * server lists is theirs to manage, and it lists nothing else. What a
	 * caller may do to a unit travels with it (`managed_from_above`), so
	 * the page offers what the server will accept and explains what it
	 * leaves out.
	 *
	 * Administering never includes files: nothing here opens, shares or
	 * moves anyone's files. Design:
	 * `docs/architecture/delegated-administration.md`.
	 */
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ApiError } from '$lib/api/client';
	import {
		createOrgUnit,
		deleteOrgUnit,
		fetchOrgTree,
		flattenUnits,
		moveOrgUnit,
		subtreeIds,
		unitPathLabel,
		updateOrgUnit,
		type OrgUnitDto,
		type OrgUnitTreeDto
	} from '$lib/api/endpoints/orgUnits';
	import ActionMenu, { type ActionMenuItem } from '$lib/components/ActionMenu.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import OrgAdminsPanel from '$lib/components/organization/OrgAdminsPanel.svelte';
	import OrgGroupsPanel from '$lib/components/organization/OrgGroupsPanel.svelte';
	import OrgLimitsPanel from '$lib/components/organization/OrgLimitsPanel.svelte';
	import OrgPeoplePanel from '$lib/components/organization/OrgPeoplePanel.svelte';
	import { unitOptions } from '$lib/components/organization/orgFormat';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog, formDialog } from '$lib/stores/dialogs.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { onMount } from 'svelte';

	type Tab = 'people' | 'groups' | 'admins' | 'limits';
	const TABS: Tab[] = ['people', 'groups', 'admins', 'limits'];
	/** The tree row for people who are in no unit. */
	const UNASSIGNED = 'unassigned';

	let tree = $state<OrgUnitTreeDto | null>(null);
	let loading = $state(true);
	let failure = $state<string | null>(null);
	/** The server said this person administers nothing (403). */
	let forbidden = $state(false);
	let tab = $state<Tab>('people');

	const units = $derived(tree?.units ?? []);
	const rows = $derived(flattenUnits(units));
	const isTenantAdmin = $derived(tree?.is_tenant_admin ?? false);
	const selectedId = $derived(page.url.searchParams.get('unit'));
	const selected = $derived(units.find((u) => u.id === selectedId) ?? null);
	const showUnassigned = $derived(isTenantAdmin && selectedId === UNASSIGNED);

	function tabLabel(which: Tab): string {
		switch (which) {
			case 'people':
				return t('organization.tab_people', 'People');
			case 'groups':
				return t('organization.tab_groups', 'Groups');
			case 'admins':
				return t('organization.tab_admins', 'Administrators');
			case 'limits':
				return t('organization.tab_limits', 'Storage limits');
		}
	}

	function tabCount(which: Tab, unit: OrgUnitDto): number | null {
		switch (which) {
			case 'people':
				return unit.user_count;
			case 'groups':
				return unit.group_count;
			case 'admins':
				return unit.admin_count;
			case 'limits':
				return null;
		}
	}

	async function load() {
		failure = null;
		try {
			tree = await fetchOrgTree();
			forbidden = false;
		} catch (e) {
			if (e instanceof ApiError && e.status === 403) forbidden = true;
			else failure = errorMessage(e);
		} finally {
			loading = false;
		}
	}

	/** Show a unit (or the people in none); the address keeps the choice. */
	function select(id: string | null) {
		const target = id
			? resolve(`/organization?unit=${encodeURIComponent(id)}`)
			: resolve('/organization');
		void goto(target, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	async function onChanged() {
		await load();
	}

	onMount(async () => {
		await load();
		// Land on something: the caller's first unit, when the address
		// names none (or one they cannot see).
		if (!selectedId || (!selected && !showUnassigned)) {
			const first = rows[0]?.unit.id;
			if (first) select(first);
		}
	});

	// ── New unit ────────────────────────────────────────────────────────

	let createOpen = $state(false);
	let draft = $state({ name: '', description: '', parent: '' });
	const createAction = useAsyncAction();
	const parentChoices = $derived(unitOptions(units));
	const canCreate = $derived(isTenantAdmin || units.length > 0);

	function openCreate() {
		draft = {
			name: '',
			description: '',
			// Under the unit on screen; a unit administrator always needs one.
			parent: selected?.id ?? (isTenantAdmin ? '' : (parentChoices[0]?.id ?? ''))
		};
		createAction.clearError();
		createOpen = true;
	}

	async function submitCreate(e: Event) {
		e.preventDefault();
		let created: OrgUnitDto | null = null;
		const ok = await createAction.run(async () => {
			created = await createOrgUnit({
				name: draft.name.trim(),
				description: draft.description.trim() || null,
				parent_id: draft.parent === '' ? null : draft.parent
			});
		});
		if (!ok) return;
		createOpen = false;
		await load();
		const made = created as OrgUnitDto | null;
		if (made) select(made.id);
	}

	// ── Unit menu ───────────────────────────────────────────────────────

	async function onEdit(unit: OrgUnitDto) {
		await formDialog({
			title: t('organization.unit_edit_title', 'Edit unit'),
			fields: [
				{ key: 'name', label: t('organization.unit_name', 'Name'), value: unit.name },
				{
					key: 'description',
					label: t('organization.unit_description', 'Description'),
					value: unit.description ?? '',
					multiline: true
				}
			],
			confirmText: t('common.save', 'Save'),
			action: async (values) => {
				const name = (values.name ?? '').trim();
				const description = (values.description ?? '').trim();
				const patch: { name?: string; description?: string | null } = {};
				if (name && name !== unit.name) patch.name = name;
				if (description !== (unit.description ?? '')) patch.description = description || null;
				if (Object.keys(patch).length === 0) return;
				await updateOrgUnit(unit.id, patch);
				await load();
			}
		});
	}

	async function onDelete(unit: OrgUnitDto) {
		await confirmDialog({
			title: t('organization.unit_delete_title', 'Delete unit'),
			message: t(
				'organization.unit_delete_message',
				{ name: unit.name },
				'Delete "{{name}}"? Only an empty unit can be deleted: move its people, groups and sub-units first.'
			),
			confirmText: t('common.delete', 'Delete'),
			danger: true,
			action: async () => {
				await deleteOrgUnit(unit.id);
				await load();
				select(
					unit.parent_id && units.some((u) => u.id === unit.parent_id) ? unit.parent_id : null
				);
			}
		});
	}

	let moveTarget = $state<OrgUnitDto | null>(null);
	let moveTo = $state('');
	const moveAction = useAsyncAction();
	// A unit cannot move under itself or anything below it.
	const moveChoices = $derived.by(() => {
		const target = moveTarget;
		if (!target) return [];
		const below = subtreeIds(units, target.id);
		return unitOptions(units, (u) => below.has(u.id));
	});

	function openMove(unit: OrgUnitDto) {
		moveAction.clearError();
		moveTo = unit.parent_id && units.some((u) => u.id === unit.parent_id) ? unit.parent_id : '';
		moveTarget = unit;
	}

	async function submitMove() {
		const target = moveTarget;
		if (!target) return;
		const ok = await moveAction.run(async () => {
			await moveOrgUnit(target.id, moveTo === '' ? null : moveTo);
		});
		if (ok) {
			moveTarget = null;
			await load();
		}
	}

	function unitActions(unit: OrgUnitDto): ActionMenuItem[] {
		const fromAbove = unit.managed_from_above;
		const hint = fromAbove
			? undefined
			: t('organization.from_above_hint', 'Decided one level up from a unit you administer.');
		return [
			{
				key: 'edit',
				label: t('organization.unit_edit', 'Rename or describe'),
				icon: 'pen',
				run: () => void onEdit(unit)
			},
			{
				key: 'move',
				label: t('organization.unit_move', 'Move under another unit'),
				icon: 'exchange-alt',
				disabled: !fromAbove,
				hint,
				run: () => openMove(unit)
			},
			{
				key: 'delete',
				label: t('organization.unit_delete', 'Delete unit'),
				icon: 'trash',
				danger: true,
				disabled: !fromAbove,
				hint,
				run: () => void onDelete(unit)
			}
		];
	}
</script>

<svelte:head><title>{t('organization.title', 'Organization')} · OxiNimbus</title></svelte:head>

<ContentSection title={t('organization.title', 'Organization')}>
	{#snippet actions()}
		{#if tree && canCreate}
			<button
				type="button"
				class="btn btn-primary"
				data-testid="org-unit-create-btn"
				onclick={openCreate}
			>
				<Icon name="plus" />
				{t('organization.unit_new', 'New unit')}
			</button>
		{/if}
	{/snippet}

	{#if forbidden}
		<EmptyState
			icon="lock"
			title={t('organization.forbidden_title', 'Nothing to manage here')}
			hint={t(
				'organization.forbidden_hint',
				'This page is for administrators of the organization or of one of its units.'
			)}
		/>
	{:else if failure}
		<EmptyState icon="exclamation-circle" title={failure} error />
	{:else if loading || !tree}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else}
		<div class="org-frame">
			<div class="org">
				<nav class="section-card org__tree" aria-label={t('organization.units', 'Units')}>
					<h2>{t('organization.units', 'Units')}</h2>
					{#if rows.length === 0}
						<p class="muted" data-testid="org-tree-empty">
							{t(
								'organization.units_empty',
								'No units yet. Create one to group people and hand its day-to-day administration to someone.'
							)}
						</p>
					{:else}
						<ul class="org__list">
							{#each rows as row (row.unit.id)}
								<li>
									<button
										type="button"
										class="org__unit"
										class:org__unit--selected={row.unit.id === selectedId}
										aria-current={row.unit.id === selectedId ? 'true' : undefined}
										style:padding-inline-start="calc(var(--space-2) + {row.depth} * var(--space-4))"
										data-testid={`org-unit-${row.unit.id}`}
										onclick={() => select(row.unit.id)}
									>
										<Icon name="people-roof" />
										<span class="org__unit-name">{row.unit.name}</span>
										{#if row.unit.administered_by_you}
											<span
												class="section-chip section-chip--admin"
												title={t(
													'organization.yours_title',
													'You are an administrator of this unit'
												)}>{t('organization.yours', 'Yours')}</span
											>
										{/if}
										<span class="org__unit-count" title={t('organization.tab_people', 'People')}
											>{row.unit.user_count}</span
										>
									</button>
								</li>
							{/each}
						</ul>
					{/if}
					{#if isTenantAdmin}
						<button
							type="button"
							class="org__unit org__unit--unassigned"
							class:org__unit--selected={showUnassigned}
							aria-current={showUnassigned ? 'true' : undefined}
							data-testid="org-unit-unassigned"
							onclick={() => select(UNASSIGNED)}
						>
							<Icon name="users" />
							<span class="org__unit-name">{t('organization.unassigned', 'People in no unit')}</span
							>
							<span class="org__unit-count">{tree.unassigned_user_count ?? 0}</span>
						</button>
					{/if}
				</nav>

				<section class="section-card org__detail">
					{#if selected}
						{@const unit = selected}
						<header class="org__head">
							<div class="org__head-text">
								<h2 class="org__name" data-testid="org-unit-title">{unit.name}</h2>
								{#if unit.parent_id && units.some((u) => u.id === unit.parent_id)}
									<p class="muted org__path">{unitPathLabel(units, unit.id)}</p>
								{/if}
								{#if unit.description}
									<p class="org__description">{unit.description}</p>
								{/if}
								{#if unit.administered_by_you && !isTenantAdmin}
									<p class="muted org__note" data-testid="org-unit-own-note">
										{t(
											'organization.own_unit_note',
											'You administer this unit. Its limit, its administrators, moving and deleting it are decided one level up.'
										)}
									</p>
								{/if}
							</div>
							<ActionMenu
								items={unitActions(unit)}
								label={t('organization.unit_actions', { name: unit.name }, 'Actions for {{name}}')}
								testId="org-unit-actions"
							/>
						</header>

						<div class="org__tabs" role="tablist">
							{#each TABS as which (which)}
								{@const count = tabCount(which, unit)}
								<button
									type="button"
									role="tab"
									aria-selected={tab === which}
									data-testid={`org-tab-${which}`}
									onclick={() => (tab = which)}
								>
									{tabLabel(which)}
									{#if count !== null}<span class="org__tab-count">{count}</span>{/if}
								</button>
							{/each}
						</div>

						<!-- One panel per unit and tab: its list, search and open
					     dialogs must not carry over to the next unit. -->
						{#key `${unit.id}:${tab}`}
							{#if tab === 'people'}
								<OrgPeoplePanel {units} {unit} {isTenantAdmin} onchanged={onChanged} />
							{:else if tab === 'groups'}
								<OrgGroupsPanel {units} {unit} {isTenantAdmin} onchanged={onChanged} />
							{:else if tab === 'admins'}
								<OrgAdminsPanel {unit} onchanged={onChanged} />
							{:else}
								<OrgLimitsPanel {unit} {isTenantAdmin} onsaved={onChanged} />
							{/if}
						{/key}
					{:else if showUnassigned}
						<header class="org__head">
							<div class="org__head-text">
								<h2 class="org__name">{t('organization.unassigned', 'People in no unit')}</h2>
								<p class="muted org__note">
									{t(
										'organization.unassigned_lead',
										'Only organization administrators manage these accounts. Move someone into a unit to hand them to its administrators.'
									)}
								</p>
							</div>
						</header>
						<OrgPeoplePanel {units} unit={null} {isTenantAdmin} onchanged={onChanged} />
					{:else}
						<EmptyState
							icon="people-roof"
							title={rows.length === 0
								? t('organization.empty_title', 'No units yet')
								: t('organization.choose_title', 'Choose a unit')}
							hint={rows.length === 0
								? t(
										'organization.empty_hint',
										'Units arrange people the way your organization is arranged. Each can have its own administrators.'
									)
								: undefined}
						/>
					{/if}
				</section>
			</div>
		</div>
	{/if}

	<!-- New unit -->
	<Modal
		open={createOpen}
		title={t('organization.unit_new', 'New unit')}
		onclose={() => !createAction.busy && (createOpen = false)}
	>
		<form
			id="org-unit-create-form"
			class="section-form"
			data-testid="org-unit-create-form"
			onsubmit={submitCreate}
		>
			<label>
				<span>{t('organization.unit_name', 'Name')}</span>
				<input
					type="text"
					required
					maxlength="120"
					bind:value={draft.name}
					disabled={createAction.busy}
					data-testid="org-unit-create-name"
					oninput={createAction.clearError}
				/>
			</label>
			<label>
				<span
					>{t('organization.unit_description', 'Description')} ({t(
						'common.optional',
						'optional'
					)})</span
				>
				<input
					type="text"
					bind:value={draft.description}
					disabled={createAction.busy}
					data-testid="org-unit-create-description"
					oninput={createAction.clearError}
				/>
			</label>
			<label>
				<span>{t('organization.unit_parent', 'Inside')}</span>
				<select
					bind:value={draft.parent}
					disabled={createAction.busy}
					data-testid="org-unit-create-parent"
					onchange={createAction.clearError}
				>
					{#if isTenantAdmin}
						<option value="">{t('organization.top_level', 'Top level')}</option>
					{/if}
					{#each parentChoices as o (o.id)}
						<option value={o.id}>{o.label}</option>
					{/each}
				</select>
			</label>
			{#if createAction.error}
				<p class="form-error" role="alert" data-testid="org-unit-create-error">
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
				form="org-unit-create-form"
				class="btn btn-primary"
				disabled={createAction.busy}
				data-testid="org-unit-create-submit">{t('common.create', 'Create')}</button
			>
		{/snippet}
	</Modal>

	<!-- Move a unit -->
	<Modal
		open={moveTarget !== null}
		title={t('organization.unit_move', 'Move under another unit')}
		onclose={() => !moveAction.busy && (moveTarget = null)}
	>
		{#if moveTarget}
			<div class="section-form">
				<p class="muted">
					{t(
						'organization.unit_move_message',
						{ name: moveTarget.name },
						'"{{name}}" moves with its people, groups and sub-units. The limits it inherits may change.'
					)}
				</p>
				<label>
					<span>{t('organization.unit_parent', 'Inside')}</span>
					<select
						bind:value={moveTo}
						disabled={moveAction.busy}
						data-testid="org-unit-move-select"
						onchange={moveAction.clearError}
					>
						{#if isTenantAdmin}
							<option value="">{t('organization.top_level', 'Top level')}</option>
						{/if}
						{#each moveChoices as o (o.id)}
							<option value={o.id}>{o.label}</option>
						{/each}
					</select>
				</label>
				{#if moveAction.error}
					<p class="form-error" role="alert" data-testid="org-unit-move-error">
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
				disabled={moveAction.busy}
				data-testid="org-unit-move-submit"
				onclick={submitMove}>{t('organization.move_confirm', 'Move')}</button
			>
		{/snippet}
	</Modal>
</ContentSection>

<style>
	/* The tree beside the unit when there is room for both; the page's own
	   width decides, not the window's (the sidebar can be open or closed). */
	.org-frame {
		container-type: inline-size;
	}

	.org {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: var(--space-4);
		align-items: start;
	}

	.org__tree,
	.org__detail {
		min-width: 0;
	}

	@container (min-width: 48rem) {
		.org {
			grid-template-columns: minmax(14rem, 18rem) minmax(0, 1fr);
		}
	}

	.org__list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.org__unit {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		width: 100%;
		padding: var(--space-2);
		border: none;
		border-radius: var(--radius-md);
		background: none;
		color: var(--color-text);
		cursor: pointer;
		text-align: start;
	}

	.org__unit:hover {
		background: var(--color-bg-hover);
	}

	.org__unit--selected,
	.org__unit--selected:hover {
		background: var(--color-accent-bg);
		color: var(--color-accent);
		font-weight: var(--weight-semibold);
	}

	.org__unit--unassigned {
		margin-top: var(--space-3);
		border-top: 1px solid var(--color-border);
		border-radius: 0 0 var(--radius-md) var(--radius-md);
		padding-top: var(--space-3);
	}

	.org__unit-name {
		flex: 1;
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.org__unit-count {
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		font-variant-numeric: tabular-nums;
		font-weight: var(--weight-normal, 400);
	}

	.org__detail {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.org__head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
	}

	.org__head-text {
		min-width: 0;
	}

	.org__name {
		margin: 0;
		font-size: var(--text-lg);
		font-weight: var(--weight-semibold);
		color: var(--color-text-heading);
		overflow-wrap: anywhere;
	}

	.org__path,
	.org__note,
	.org__description {
		margin: var(--space-1) 0 0;
	}

	.org__tabs {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1);
		border-bottom: 1px solid var(--color-border);
	}

	.org__tabs button {
		padding: var(--space-2) var(--space-3);
		border: none;
		border-bottom: 2px solid transparent;
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
	}

	.org__tabs button[aria-selected='true'] {
		color: var(--color-text);
		border-bottom-color: var(--color-accent);
	}

	.org__tab-count {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 1.5em;
		margin-inline-start: var(--space-1);
		padding: 0 0.4em;
		border-radius: var(--radius-full);
		background: var(--color-bg-muted);
		color: var(--color-text-muted);
		font-size: 0.85em;
		font-variant-numeric: tabular-nums;
	}
</style>
