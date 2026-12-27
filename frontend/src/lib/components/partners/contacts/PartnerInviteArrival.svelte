<script lang="ts">
	/**
	 * The panel an invitation link opens: "Someone at … invited you to be
	 * their contact", with Accept and Not now.
	 *
	 * **Opening a link accepts nothing.** A link can be sent by anyone, and
	 * accepting makes two people contacts who can share with each other, so
	 * the request goes out on the Accept click and never before. Either
	 * button also tells the page to take the invitation out of the address
	 * (`onanswered`), so reloading the page does not ask a second time.
	 *
	 * A refusal is the server's own sentence (an organization that is not an
	 * approved partner, an invitation that was already used or has expired)
	 * and is shown here, where the person pressed the button.
	 */
	import { acceptPartnerInvite, type PartnerContactDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import PartnerPanel from './PartnerPanel.svelte';
	import { hostToShow, nowContactMessage, type LinkInvite } from './partnerContactsFormat';

	interface Props {
		invite: LinkInvite;
		/** A button was pressed: the invitation leaves the address. */
		onanswered: () => void;
		/** The invitation went through: this person is a contact now. */
		onaccepted: (contact: PartnerContactDto) => void;
		/** Take the panel away. */
		onclose: () => void;
	}

	let { invite, onanswered, onaccepted, onclose }: Props = $props();

	const accepting = useAsyncAction(partnerErrorMessage);
	let contact = $state<PartnerContactDto | null>(null);

	// The address in the link is whatever the link's author typed. Only
	// something shaped like a server address is repeated in the title.
	const host = $derived(hostToShow(invite.providerDomain));
	const title = $derived(
		host
			? t(
					'partners.arrival_title',
					{ partner: host },
					'Someone at {{partner}} invited you to be their contact'
				)
			: t(
					'partners.arrival_title_unnamed',
					'Someone at another organization invited you to be their contact'
				)
	);

	async function accept() {
		onanswered();
		await accepting.run(async () => {
			const made = await acceptPartnerInvite(invite);
			contact = made;
			onaccepted(made);
		});
	}

	function notNow() {
		onanswered();
		onclose();
	}
</script>

{#if contact}
	{@const made = contact}
	<!-- Takes the place of the question, Accept button included, so it takes
	     the keyboard too. -->
	<PartnerPanel
		tone="success"
		icon="check-circle"
		title={t('partners.arrival_accepted_title', 'Invitation accepted')}
		focusOnMount
		testid="partner-arrival-accepted"
	>
		<p role="status">{nowContactMessage(made)}</p>
		{#snippet actions()}
			<Button onclick={onclose} data-testid="partner-arrival-close-btn">
				{t('common.close', 'Close')}
			</Button>
		{/snippet}
	</PartnerPanel>
{:else}
	<PartnerPanel icon="envelope" {title} testid="partner-arrival">
		<p>
			{t(
				'partners.arrival_body',
				'If you accept, the two of you become contacts and can share files and folders with each other. Accept only if you were expecting this invitation.'
			)}
		</p>
		{#if accepting.error}
			<p class="form-error" role="alert" data-testid="partner-arrival-error">
				{accepting.error}
			</p>
		{/if}
		{#snippet actions()}
			<Button disabled={accepting.busy} onclick={notNow} data-testid="partner-arrival-later-btn">
				{t('partners.arrival_not_now', 'Not now')}
			</Button>
			<Button
				variant="primary"
				disabled={accepting.busy}
				onclick={accept}
				data-testid="partner-arrival-accept-btn"
			>
				{accepting.busy ? t('partners.accepting', 'Accepting…') : t('partners.accept', 'Accept')}
			</Button>
		{/snippet}
	</PartnerPanel>
{/if}
