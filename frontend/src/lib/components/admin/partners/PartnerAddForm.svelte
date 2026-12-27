<script lang="ts">
	/**
	 * "Add a partner": the address of the partner's server, the name members
	 * see for it, and when the approval ends.
	 *
	 * The server contacts the partner's server before it answers, so a
	 * submit can take a few seconds: the form says what it is waiting for,
	 * and a partner that cannot be reached or does not offer sharing comes
	 * back as a refusal shown here, with everything typed still in place.
	 *
	 * When nothing can be added (no address for this organization yet, or
	 * the limit is reached) the form stays visible but disabled, with the
	 * reason above it: a form that vanishes reads as a broken page.
	 */
	import { addPartner, type AddPartnerDto, type PartnerDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { todayIso } from '$lib/utils/dateInput';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import PartnerDetailFields from './PartnerDetailFields.svelte';
	import { endDayProblem, endOfDayIso } from './partnerFormat';

	interface Props {
		/** Why nothing can be added now, in words; `null` when a partner can be. */
		blocked: string | null;
		onadded: (partner: PartnerDto) => void;
	}

	let { blocked, onadded }: Props = $props();

	let host = $state('');
	let name = $state('');
	let endDay = $state('');
	/** The name of the partner just added, for the line under the form. */
	let added = $state<string | null>(null);
	const action = useAsyncAction(partnerErrorMessage);

	const off = $derived(blocked !== null || action.busy);

	function edited() {
		action.clearError();
		added = null;
	}

	async function submit(e: Event) {
		e.preventDefault();
		const address = host.trim();
		if (blocked !== null || action.busy || !address) return;
		added = null;
		await action.run(async () => {
			// The address goes as typed: the server reads a bare name, a name
			// with a port, or a pasted link.
			const dto: AddPartnerDto = { host: address };
			const shown = name.trim();
			if (shown) dto.display_name = shown;
			// An end date that cannot be read is refused here, not dropped:
			// dropped, the partner would be approved without an end.
			const unreadable = endDayProblem(endDay);
			if (unreadable) throw new Error(unreadable);
			const ends = endOfDayIso(endDay);
			if (ends) dto.expires_at = ends;
			const partner = await addPartner(dto);
			host = '';
			name = '';
			endDay = '';
			added = partner.display_name;
			onadded(partner);
		});
	}
</script>

<div class="partner-add">
	{#if blocked}
		<p class="section-result section-result--warn" data-testid="admin-partners-add-blocked">
			{blocked}
		</p>
	{/if}
	<form class="section-form" data-testid="admin-partners-add-form" onsubmit={submit}>
		<label>
			<span>{t('admin.partners.field_address', "Address of the partner's server")}</span>
			<input
				type="text"
				required
				autocomplete="off"
				autocapitalize="off"
				spellcheck="false"
				placeholder={t('admin.partners.field_address_placeholder', 'cloud.partner.example')}
				bind:value={host}
				disabled={off}
				data-testid="admin-partners-add-host"
				oninput={edited}
			/>
			<span class="muted">
				{t(
					'admin.partners.field_address_hint',
					"As the partner's administrator gave it to you. A pasted link such as https://cloud.partner.example/ works too."
				)}
			</span>
		</label>
		<PartnerDetailFields
			bind:name
			bind:endDay
			minDay={todayIso()}
			disabled={off}
			testIdPrefix="admin-partners-add"
			oninput={edited}
		/>
		{#if action.busy}
			<p class="section-result" role="status" data-testid="admin-partners-add-busy">
				{t('admin.partners.add_busy', "Asking the partner's server…")}
			</p>
		{/if}
		{#if action.error}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="admin-partners-add-error"
			>
				{action.error}
			</p>
		{/if}
		{#if added}
			<p
				class="section-result section-result--ok"
				role="status"
				data-testid="admin-partners-add-done"
			>
				{t('admin.partners.add_done', { name: added }, '{{name}} is now a partner organization.')}
			</p>
		{/if}
		<div class="section-card__actions">
			<Button
				variant="primary"
				type="submit"
				icon="plus"
				disabled={off}
				data-testid="admin-partners-add-submit"
			>
				{t('admin.partners.add_submit', 'Add partner')}
			</Button>
		</div>
	</form>
</div>

<style>
	.partner-add {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-width: 0;
	}

	/* While the form is off (no address set, or as many partners as there
	   may be) its fields look it, as the button does. */
	.partner-add :global(input:disabled) {
		background: var(--color-bg-muted);
		color: var(--color-text-muted);
		cursor: not-allowed;
	}

	.partner-add p {
		margin: 0;
	}
</style>
