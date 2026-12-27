<script lang="ts">
	/**
	 * Admin › Policies: the organization's partner organizations.
	 *
	 * A partner is another organization, on this server or on another one,
	 * that an administrator approved. People here can then invite people
	 * there, and each side can share files and folders with the other's
	 * people. Approving shares nothing by itself, and the intro says so,
	 * because "approve" otherwise reads as "open everything".
	 *
	 * The card owns the list and loads it once; its three parts
	 * (`./partners/`) each change one thing and hand the server's answer
	 * back, so nothing on screen is ever a guess:
	 *
	 * - `PartnerAddressSection`: the address partners know this organization
	 *   by, and the entry for a partner that runs OpenCloud;
	 * - `PartnerAddForm`: approve an organization;
	 * - `PartnerTable`: the list, with check, suspend, edit and remove.
	 *
	 * **Off means absent.** The operator switches the whole feature on
	 * (`serverConfig.features.partner_sharing`); when it is off every one of
	 * these routes answers 404. The admin page mounts this card behind that
	 * flag, and the card checks it again itself: it then renders nothing and
	 * asks the server nothing, wherever it is mounted.
	 *
	 * A failed load is said in the card, with a way to try again, never a
	 * blank card. Design: `docs/architecture/partner-sharing.md`.
	 */
	import { onMount } from 'svelte';
	import {
		fetchPartnerList,
		type PartnerDto,
		type PartnerListDto
	} from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { serverConfig } from '$lib/stores/serverConfig.svelte';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import PartnerAddForm from './partners/PartnerAddForm.svelte';
	import PartnerAddressSection from './partners/PartnerAddressSection.svelte';
	import PartnerTable from './partners/PartnerTable.svelte';

	const enabled = $derived(serverConfig.features.partner_sharing);

	let list = $state<PartnerListDto | null>(null);
	let loadError = $state<string | null>(null);
	let loading = $state(false);

	async function load() {
		loading = true;
		loadError = null;
		try {
			list = await fetchPartnerList();
		} catch (e) {
			loadError = partnerErrorMessage(e);
		} finally {
			loading = false;
		}
	}

	onMount(() => {
		if (enabled) void load();
	});

	/** Why nothing can be added now, or `null` when a partner can be. */
	const addBlocked = $derived.by(() => {
		if (!list) return null;
		if (!list.own_host) {
			return t(
				'admin.partners.add_blocked_address',
				'A partner can be added once your organization has an address (above).'
			);
		}
		if (list.partners.length >= list.max_partners) {
			return t(
				'admin.partners.add_blocked_limit',
				{ max: list.max_partners },
				'You have reached the limit of {{max}} partner organizations. Remove one to add another.'
			);
		}
		return null;
	});

	function setPartners(partners: PartnerDto[]) {
		if (list) list = { ...list, partners };
	}

	function onAdded(partner: PartnerDto) {
		setPartners([...(list?.partners ?? []), partner]);
	}

	function onChanged(partner: PartnerDto) {
		setPartners((list?.partners ?? []).map((p) => (p.id === partner.id ? partner : p)));
	}

	function onRemoved(id: string) {
		setPartners((list?.partners ?? []).filter((p) => p.id !== id));
	}
</script>

{#if enabled}
	<div class="section-card" data-testid="admin-partners-card">
		<h2>{t('admin.partners.title', 'Partner organizations')}</h2>
		<p class="muted">
			{t(
				'admin.partners.intro',
				'Approving a partner organization lets people here invite people there and share files and folders with them, and lets people there do the same with people here. Nothing is shared until someone shares it.'
			)}
		</p>
		{#if loadError}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="admin-partners-load-error"
			>
				{loadError}
			</p>
			<div class="section-card__actions">
				<Button small disabled={loading} data-testid="admin-partners-retry" onclick={load}>
					{t('common.retry', 'Try Again')}
				</Button>
			</div>
		{:else if !list}
			<p class="muted">{t('common.loading', 'Loading…')}</p>
		{:else}
			<div class="partners-card__parts">
				<section class="partners-card__part">
					<h3 class="partners-card__subtitle">
						{t('admin.partners.address_title', "Your organization's address")}
					</h3>
					<PartnerAddressSection {list} onchanged={(next) => (list = next)} />
				</section>

				<section class="partners-card__part">
					<h3 class="partners-card__subtitle">{t('admin.partners.add_title', 'Add a partner')}</h3>
					<PartnerAddForm blocked={addBlocked} onadded={onAdded} />
				</section>

				<section class="partners-card__part">
					<h3 class="partners-card__subtitle">
						{t('admin.partners.list_title', 'Partners')}
						<span class="partners-card__count" data-testid="admin-partners-count">
							{t(
								'admin.partners.list_count',
								{ count: list.partners.length, max: list.max_partners },
								'{{count}} of {{max}}'
							)}
						</span>
					</h3>
					<PartnerTable partners={list.partners} onchanged={onChanged} onremoved={onRemoved}>
						{#snippet empty()}
							<EmptyState
								icon="building-circle-check"
								title={t('admin.partners.empty_title', 'No partner organizations yet')}
								hint={t(
									'admin.partners.empty_hint',
									'Add one above. Until then, nobody here can invite or share with people at another organization.'
								)}
							/>
						{/snippet}
					</PartnerTable>
				</section>
			</div>
		{/if}
	</div>
{/if}

<style>
	.partners-card__parts {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
		margin-top: var(--space-4);
	}

	/* Three parts of one card, not three cards: a rule above each is enough
	   to tell them apart. */
	.partners-card__part {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-width: 0;
		padding-top: var(--space-4);
		border-top: 1px solid var(--color-border-faint);
	}

	/* The empty state is sized for a whole page; here it is the last of
	   three parts of a card. `/partners` does the same. */
	.partners-card__part :global(.empty-state) {
		min-height: 0;
		padding-block: var(--space-6);
	}

	.partners-card__subtitle {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: var(--space-2);
		margin: 0;
		color: var(--color-text-heading);
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
	}

	.partners-card__count {
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		font-weight: var(--weight-normal);
		font-variant-numeric: tabular-nums;
	}
</style>
