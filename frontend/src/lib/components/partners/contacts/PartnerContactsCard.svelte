<script lang="ts">
	/**
	 * "Your contacts": the people at partner organizations the member can
	 * share with, and removing one.
	 *
	 * The page owns the list (an accepted invitation adds to it from two
	 * other places) and hands it down; this card draws it and removes.
	 *
	 * Removing takes the person off the list only: what was already shared
	 * with them stays shared, and sharing with them again needs a new
	 * invitation. The note under the table says so before the click, and
	 * the button needs a second click (`ConfirmButton`).
	 *
	 * A contact with `usable` false is kept and shown muted: the partnership
	 * is suspended or over, which is the administrator's doing and may be
	 * undone, so the row explains itself instead of vanishing.
	 *
	 * Names, emails and organization names come from the partner. They are
	 * rendered as text only.
	 */
	import { removePartnerContact, type PartnerContactDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { formatDate } from '$lib/utils/display';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { contactLabel } from './partnerContactsFormat';

	interface Props {
		contacts: PartnerContactDto[];
		loading: boolean;
		/** Why the list could not be read, in the server's words. */
		failure: string | null;
		onretry: () => void;
		/** The server removed this contact: take it off the list. */
		onremoved: (id: string) => void;
	}

	let { contacts, loading, failure, onretry, onremoved }: Props = $props();

	let removingId = $state<string | null>(null);
	let removeError = $state<string | null>(null);

	async function remove(contact: PartnerContactDto) {
		removingId = contact.id;
		removeError = null;
		try {
			await removePartnerContact(contact.id);
			onremoved(contact.id);
		} catch (e) {
			removeError = partnerErrorMessage(e);
		} finally {
			removingId = null;
		}
	}
</script>

<section class="section-card partner-contacts" data-testid="partner-contacts-card">
	<h2>{t('partners.contacts_title', 'Your contacts')}</h2>

	{#if failure}
		<p
			class="section-result section-result--error"
			role="alert"
			data-testid="partner-contacts-error"
		>
			{failure}
		</p>
		<div class="section-card__actions">
			<Button small onclick={onretry} data-testid="partner-contacts-retry-btn">
				{t('common.retry', 'Try Again')}
			</Button>
		</div>
	{:else if loading}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if contacts.length === 0}
		<EmptyState
			icon="users"
			title={t('partners.contacts_empty_title', 'No contacts yet')}
			hint={t(
				'partners.contacts_empty_hint',
				'To get a contact, invite someone at a partner organization, or accept an invitation that someone sent you. Both are further down this page.'
			)}
		/>
	{:else}
		{#snippet whoCell(c: PartnerContactDto)}
			<div class="partner-contacts__stack">
				<span class="partner-contacts__name" class:partner-contacts__name--paused={!c.usable}>
					{contactLabel(c)}
				</span>
				{#if c.name.trim() && c.email.trim()}
					<span class="muted">{c.email}</span>
				{/if}
				{#if !c.usable}
					<span class="partner-contacts__paused" data-testid={`partner-contact-paused-${c.id}`}>
						<Icon name="pause" />
						{t(
							'partners.contact_paused',
							'Sharing is paused: an administrator has suspended or ended this partnership, or switched this person off'
						)}
					</span>
				{/if}
			</div>
		{/snippet}

		{#snippet orgCell(c: PartnerContactDto)}
			<div class="partner-contacts__stack">
				{#if c.partner_name.trim()}
					<span class:muted={!c.usable}>{c.partner_name}</span>
				{/if}
				<span class="muted">{c.partner_host}</span>
			</div>
		{/snippet}

		{#snippet sinceCell(c: PartnerContactDto)}
			<span class="muted">{formatDate(c.created_at)}</span>
		{/snippet}

		{#snippet actionsCell(c: PartnerContactDto)}
			<ConfirmButton
				class="btn btn-secondary btn-sm"
				title={t(
					'partners.contact_remove_title',
					{ name: contactLabel(c) },
					'Remove {{name}} from your contacts'
				)}
				disabled={removingId === c.id}
				data-testid={`partner-contact-remove-${c.id}`}
				onconfirm={() => void remove(c)}>{t('common.remove', 'Remove')}</ConfirmButton
			>
		{/snippet}

		<DataTable
			variant="partner-contacts"
			rows={contacts}
			rowKey={(c) => c.id}
			rowTestId={(c) => `partner-contact-${c.id}`}
			testId="partner-contacts-table"
			columns={[
				{
					area: 'who',
					label: t('partners.col_name', 'Name'),
					cell: whoCell,
					unlabelled: true
				},
				{ area: 'org', label: t('partners.col_organization', 'Organization'), cell: orgCell },
				{ area: 'since', label: t('partners.col_since', 'Contact since'), cell: sinceCell },
				{
					area: 'actions',
					label: t('partners.col_actions', 'Actions'),
					cell: actionsCell,
					unlabelled: true
				}
			]}
		/>

		<p class="muted partner-contacts__note" data-testid="partner-contacts-remove-note">
			{t(
				'partners.contact_remove_note',
				'If you remove a contact, what you already shared with them stays shared. To share with them again, you need a new invitation.'
			)}
		</p>
		{#if removeError}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="partner-contact-remove-error"
			>
				{removeError}
			</p>
		{/if}
	{/if}
</section>

<style>
	/* The empty state is sized for a whole page; here it sits above the two
	   cards it points at, so it must not push them off the screen. */
	.partner-contacts :global(.empty-state) {
		min-height: 0;
		padding-block: var(--space-6);
	}

	.partner-contacts__stack {
		display: flex;
		flex-direction: column;
		min-width: 0;
		/* An address or a long name is one word: break it when a card is
		   narrower than it (`break-word` leaves the table's columns alone). */
		overflow-wrap: break-word;
	}

	.partner-contacts__name {
		font-weight: var(--weight-semibold);
	}

	.partner-contacts__name--paused {
		font-weight: var(--weight-normal);
		color: var(--color-text-muted);
	}

	.partner-contacts__paused {
		color: var(--color-warning-text);
		font-size: var(--text-sm);
	}

	.partner-contacts__note {
		margin: var(--space-3) 0 0;
	}
</style>
