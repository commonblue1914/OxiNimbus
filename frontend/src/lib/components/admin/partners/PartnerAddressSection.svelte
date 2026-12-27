<script lang="ts">
	/**
	 * "Your organization's address": what a partner's administrator enters
	 * on their side to approve this organization, with a Copy button, and
	 * the ready-made entry for a partner that runs OpenCloud.
	 *
	 * Three cases, all decided by the server's answer:
	 *
	 * - an address is set: show it; where the server offers more than one,
	 *   changing it sits behind "Change" with a warning, because every
	 *   partner then has to be told;
	 * - none yet, with choices: a select and Save. Nothing is preselected
	 *   and nothing is saved until the administrator picks and clicks;
	 * - none, and no choice: it comes from the server's settings, so the
	 *   card says who has to act instead of offering a control that cannot
	 *   work.
	 *
	 * A refused save stays in the form and the address stays what the server
	 * holds (`docs/architecture/ui-conventions.md`).
	 */
	import { tick } from 'svelte';
	import { setPartnerAddress, type PartnerListDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { copyText } from '$lib/utils/clipboard';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';

	interface Props {
		list: PartnerListDto;
		/** The address was saved: the server's new answer replaces the list. */
		onchanged: (list: PartnerListDto) => void;
	}

	let { list, onchanged }: Props = $props();

	const ownHost = $derived(list.own_host ?? null);
	const choices = $derived(list.own_host_choices);
	// Only worth offering when there is something else to change to.
	const canChange = $derived(ownHost !== null && choices.some((c) => c !== ownHost));

	/** The "Change" form is open (an address is already set). */
	let changing = $state(false);
	let pick = $state('');
	const action = useAsyncAction(partnerErrorMessage);

	/** The form's select, which takes the keyboard when "Change" opens it. */
	let select = $state<HTMLSelectElement | null>(null);

	// "Change" gives way to the form it opens, so the keyboard moves into
	// the form with it rather than being left on a button that is gone.
	async function startChange() {
		pick = ownHost ?? '';
		action.clearError();
		changing = true;
		await tick();
		select?.focus();
	}

	/** The row that shows the address, with its Copy and Change buttons. */
	let row = $state<HTMLElement | null>(null);

	/**
	 * The form closed (saved or cancelled) and its buttons went with it:
	 * hand the keyboard to the row above instead of leaving it on nothing,
	 * from where the next Tab would start at the top of the page. "Change"
	 * where it is offered, which is where a cancelled change came from;
	 * otherwise "Copy", the next thing to do with a new address.
	 */
	async function focusAddressRow() {
		await tick();
		const next =
			row?.querySelector<HTMLElement>('.partner-address__change') ??
			row?.querySelector<HTMLElement>('button');
		next?.focus();
	}

	function cancelChange() {
		changing = false;
		action.clearError();
		void focusAddressRow();
	}

	async function save(e: Event) {
		e.preventDefault();
		const want = pick;
		if (!want || want === ownHost) return;
		const saved = await action.run(async () => {
			onchanged(await setPartnerAddress(want));
			changing = false;
			pick = '';
		});
		if (saved) await focusAddressRow();
	}
</script>

{#snippet chooser()}
	<form class="section-form" data-testid="admin-partners-address-form" onsubmit={save}>
		<label>
			<span>{t('admin.partners.address_select', 'Address')}</span>
			<select
				bind:this={select}
				bind:value={pick}
				required
				disabled={action.busy}
				data-testid="admin-partners-address-select"
				onchange={action.clearError}
			>
				{#if !ownHost}
					<option value="" disabled>
						{t('admin.partners.address_choose', 'Choose an address…')}
					</option>
				{/if}
				{#each choices as choice (choice)}
					<option value={choice}>{choice}</option>
				{/each}
			</select>
		</label>
		{#if action.error}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="admin-partners-address-error"
			>
				{action.error}
			</p>
		{/if}
		<div class="section-card__actions">
			{#if changing}
				<Button disabled={action.busy} onclick={cancelChange}>
					{t('common.cancel', 'Cancel')}
				</Button>
			{/if}
			<Button
				variant="primary"
				type="submit"
				disabled={action.busy || !pick || pick === ownHost}
				data-testid="admin-partners-address-save"
			>
				{action.busy ? t('common.saving', 'Saving…') : t('common.save', 'Save')}
			</Button>
		</div>
	</form>
{/snippet}

<div class="partner-address">
	{#if ownHost}
		{@const host = ownHost}
		<div class="partner-address__row" bind:this={row}>
			<code class="partner-address__value section-mono" data-testid="admin-partners-own-host"
				>{host}</code
			>
			<Button
				small
				icon="copy"
				data-testid="admin-partners-copy-host"
				onclick={() => copyText(host)}
			>
				{t('common.copy', 'Copy')}
			</Button>
			{#if canChange && !changing}
				<Button
					small
					class="partner-address__change"
					data-testid="admin-partners-change-host"
					onclick={startChange}
				>
					{t('admin.partners.address_change', 'Change')}
				</Button>
			{/if}
		</div>
		<p class="muted">
			{t(
				'admin.partners.address_hint',
				"A partner's administrator enters exactly this address on their side to approve your organization."
			)}
		</p>
		{#if changing}
			<p class="section-result section-result--warn" data-testid="admin-partners-change-warning">
				{t(
					'admin.partners.address_change_warning',
					"After you save, partners must use the new address. Tell each partner's administrator the new address, so they can enter it on their side."
				)}
			</p>
			{@render chooser()}
		{/if}
	{:else if choices.length > 0}
		<p class="section-result section-result--warn" data-testid="admin-partners-address-missing">
			{t(
				'admin.partners.address_missing',
				"Nothing can be shared until an address is chosen. It is what a partner's administrator enters on their side to approve your organization."
			)}
		</p>
		{@render chooser()}
	{:else}
		<p class="section-result section-result--warn" data-testid="admin-partners-address-unset">
			{t(
				'admin.partners.address_unset',
				"Your organization has no address for partners yet. It comes from the server's settings: ask the person who runs the server to set it. Nothing can be shared until then."
			)}
		</p>
	{/if}

	{#if list.opencloud_entry}
		{@const entry = list.opencloud_entry}
		<!-- A native disclosure: closed by default, and the browser owns the
		     open state and the keyboard handling. -->
		<details class="partner-address__opencloud" data-testid="admin-partners-opencloud">
			<summary>{t('admin.partners.opencloud_title', 'For a partner that uses OpenCloud')}</summary>
			<div class="partner-address__opencloud-body">
				<p class="muted">
					{t(
						'admin.partners.opencloud_hint',
						"Their administrator adds this entry to their server's list of trusted servers. Sharing between servers must also be switched on there."
					)}
				</p>
				<pre
					class="partner-address__entry section-mono"
					data-testid="admin-partners-opencloud-entry">{entry}</pre>
				<div class="partner-address__row">
					<Button
						small
						icon="copy"
						data-testid="admin-partners-copy-opencloud"
						onclick={() => copyText(entry)}
					>
						{t('common.copy', 'Copy')}
					</Button>
				</div>
			</div>
		</details>
	{/if}
</div>

<style>
	.partner-address,
	.partner-address__opencloud-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-width: 0;
	}

	.partner-address p {
		margin: 0;
	}

	.partner-address__row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.partner-address__value {
		padding: var(--space-1) var(--space-2);
		border-radius: var(--radius-md);
		background: var(--color-bg-subtle);
		color: var(--color-text);
		font-size: var(--text-base);
		overflow-wrap: anywhere;
	}

	.partner-address__opencloud summary {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
		cursor: pointer;
	}

	.partner-address__opencloud-body {
		margin-top: var(--space-2);
	}

	/* The entry is copied, not read: it scrolls sideways inside its box
	   rather than wrapping into something that no longer looks like what
	   gets pasted, and never widens the card. */
	.partner-address__entry {
		margin: 0;
		padding: var(--space-3);
		max-width: 100%;
		overflow-x: auto;
		border-radius: var(--radius-md);
		background: var(--color-bg-subtle);
		color: var(--color-text);
		font-size: var(--text-sm);
	}
</style>
