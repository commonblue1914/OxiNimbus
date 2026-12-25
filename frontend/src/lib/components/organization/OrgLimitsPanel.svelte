<script lang="ts">
	/**
	 * One unit's storage limits: what a new person gets by default, and
	 * the most a unit administrator may give anyone here.
	 *
	 * Both inherit. A unit that sets nothing uses what is in force above
	 * it, so each row shows the unit's own value AND the one in force, and
	 * says which is which — the number a unit administrator will be held to
	 * is the one in force, wherever it was set.
	 *
	 * The cap is the unit's leash, so it is set from above: a unit's own
	 * administrators can read it and not move it (`managed_from_above`).
	 */
	import { updateOrgUnit, type OrgUnitDto } from '$lib/api/endpoints/orgUnits';
	import QuotaEditor from '$lib/components/QuotaEditor.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { formatBytes } from '$lib/utils/format';

	interface Props {
		unit: OrgUnitDto;
		isTenantAdmin: boolean;
		/** The unit as the server now has it. */
		onsaved: (unit: OrgUnitDto) => void;
	}

	let { unit, isTenantAdmin, onsaved }: Props = $props();

	type Which = 'default' | 'cap';

	let editing = $state<Which | null>(null);
	let busy = $state(false);
	let failure = $state<string | null>(null);

	const ownDefault = $derived(unit.default_quota_bytes ?? null);
	const ownCap = $derived(unit.max_quota_bytes ?? null);
	const effectiveDefault = $derived(unit.effective_default_quota_bytes ?? null);
	const effectiveCap = $derived(unit.effective_max_quota_bytes ?? null);
	const canSetCap = $derived(unit.managed_from_above);

	function open(which: Which) {
		failure = null;
		editing = which;
	}

	async function save(result: { unlimited: boolean; bytes: number }) {
		const which = editing;
		if (!which) return;
		busy = true;
		failure = null;
		try {
			// Zero in the editor clears the unit's own value: it then
			// inherits. The server reads `null` as "remove", never zero.
			const value = result.unlimited ? null : result.bytes;
			const updated = await updateOrgUnit(
				unit.id,
				which === 'default' ? { default_quota_bytes: value } : { max_quota_bytes: value }
			);
			editing = null;
			onsaved(updated);
		} catch (e) {
			failure = errorMessage(e);
		} finally {
			busy = false;
		}
	}
</script>

<div class="limits">
	<div class="limits__row" data-testid="org-limit-default">
		<div class="limits__text">
			<h3 class="limits__title">
				{t('organization.limit_default_title', 'Storage for a new person')}
			</h3>
			<p class="muted limits__lead">
				{t(
					'organization.limit_default_lead',
					'What someone added to this unit gets when no amount is given.'
				)}
			</p>
			<p class="limits__value">
				{#if ownDefault}
					<strong>{formatBytes(ownDefault)}</strong>
					{#if effectiveDefault && effectiveDefault < ownDefault}
						<span class="muted"
							>{t(
								'organization.limit_default_lowered',
								{ amount: formatBytes(effectiveDefault) },
								'held to {{amount}} by the limit in force'
							)}</span
						>
					{/if}
				{:else if effectiveDefault}
					<strong>{formatBytes(effectiveDefault)}</strong>
					<span class="muted">{t('organization.limit_inherited', 'from a unit above')}</span>
				{:else}
					<strong>{t('organization.limit_server_default', "The server's default")}</strong>
					<span class="muted">{t('organization.limit_not_set', 'nothing set here or above')}</span>
				{/if}
			</p>
		</div>
		<button
			type="button"
			class="btn btn-secondary btn-sm"
			data-testid="org-limit-default-edit"
			onclick={() => open('default')}>{t('organization.limit_change', 'Change')}</button
		>
	</div>

	<div class="limits__row" data-testid="org-limit-cap">
		<div class="limits__text">
			<h3 class="limits__title">
				{t('organization.limit_cap_title', 'Most storage a unit administrator may give')}
			</h3>
			<p class="muted limits__lead">
				{t(
					'organization.limit_cap_lead',
					'Applies to everyone in this unit and below. Organization administrators are not bound by it.'
				)}
			</p>
			<p class="limits__value">
				{#if effectiveCap}
					<strong>{formatBytes(effectiveCap)}</strong>
					{#if !ownCap || effectiveCap < ownCap}
						<span class="muted">{t('organization.limit_inherited', 'from a unit above')}</span>
					{/if}
				{:else}
					<strong>{t('organization.limit_none', 'No limit')}</strong>
				{/if}
			</p>
			{#if !canSetCap}
				<p class="muted limits__lead" data-testid="org-limit-cap-note">
					{t(
						'organization.limit_cap_from_above',
						'You administer this unit yourself, so this limit is set one level up.'
					)}
				</p>
			{/if}
		</div>
		{#if canSetCap}
			<button
				type="button"
				class="btn btn-secondary btn-sm"
				data-testid="org-limit-cap-edit"
				onclick={() => open('cap')}>{t('organization.limit_change', 'Change')}</button
			>
		{/if}
	</div>
</div>

<QuotaEditor
	open={editing !== null}
	title={editing === 'cap'
		? t('organization.limit_cap_title', 'Most storage a unit administrator may give')
		: t('organization.limit_default_title', 'Storage for a new person')}
	subjectName={unit.name}
	initialBytes={editing === 'cap' ? ownCap : ownDefault}
	{busy}
	error={failure}
	zeroHint={editing === 'cap'
		? isTenantAdmin
			? t('organization.limit_cap_zero', 'Set to 0 for no limit of its own.')
			: t(
					'organization.limit_cap_zero_unit',
					'Set to 0 for no limit of its own. It cannot be above the limit in force above this unit.'
				)
		: t('organization.limit_default_zero', 'Set to 0 to use what is in force above this unit.')}
	testIdPrefix="org-limit"
	onclose={() => (editing = null)}
	onsave={save}
/>

<style>
	.limits {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.limits__row {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--color-bg-subtle);
	}

	.limits__text {
		flex: 1 1 16rem;
		min-width: 0;
	}

	.limits__title {
		margin: 0;
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
		color: var(--color-text-heading);
	}

	.limits__lead {
		margin: var(--space-1) 0 0;
	}

	.limits__value {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: var(--space-2);
		margin: var(--space-2) 0 0;
	}
</style>
