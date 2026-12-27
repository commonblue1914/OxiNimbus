<script lang="ts">
	/**
	 * `/partners`: the member's contacts at partner organizations, and the
	 * invitations that make them.
	 *
	 * A member reaches a person at a partner by invitation only: one of the
	 * two creates an invitation, the other accepts it, and from then on
	 * they are contacts who can share files and folders with each other.
	 * This page is both halves: the list of contacts, making an invitation,
	 * and accepting one (a pasted code, or a link that lands here as
	 * `/partners?token=…&providerDomain=…`, which is why the route must
	 * keep this name).
	 *
	 * **Nothing here happens without a click.** A link only opens a panel
	 * that asks; the request goes out on Accept.
	 *
	 * **Who sees it.** The feature is off unless the operator turned it on,
	 * and guests never have it: both get a plain explanation and no request
	 * is made (the server would answer 404 or 403). A signed-out visitor
	 * gets nothing either, and for a reason worth keeping: the root layout
	 * is already sending them to sign in with this address, invitation
	 * included, as the way back. A request made meanwhile would be answered
	 * 401, and the client's "session expired" handling
	 * (`hooks.client.ts`) then sends the browser to the sign-in page with
	 * no way back: the invitation would be lost.
	 *
	 * Each section loads and fails on its own; one that cannot be read does
	 * not blank the others.
	 */
	import { tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { listPartnerContacts, type PartnerContactDto } from '$lib/api/endpoints/partners';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import PartnerAcceptCard from '$lib/components/partners/contacts/PartnerAcceptCard.svelte';
	import PartnerContactsCard from '$lib/components/partners/contacts/PartnerContactsCard.svelte';
	import PartnerInviteArrival from '$lib/components/partners/contacts/PartnerInviteArrival.svelte';
	import PartnerInvitesSection from '$lib/components/partners/contacts/PartnerInvitesSection.svelte';
	import {
		linkInviteFrom,
		linkInviteKey,
		upsertContact,
		type LinkInvite
	} from '$lib/components/partners/contacts/partnerContactsFormat';
	import { t } from '$lib/i18n/index.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { partnerSharingAvailable } from '$lib/utils/partnerSharing';

	const signedIn = $derived(session.isAuthenticated);
	const available = $derived(partnerSharingAvailable());

	// ── An invitation that arrived as a link ────────────────────────────

	/**
	 * The invitation in the address, kept here once seen: answering it
	 * takes it out of the address, while the panel stays to show how the
	 * answer went.
	 */
	let arrival = $state<LinkInvite | null>(null);

	$effect(() => {
		const fromLink = linkInviteFrom(page.url.searchParams);
		if (fromLink) arrival = fromLink;
	});

	/**
	 * Take the invitation out of the address, so reloading the page does
	 * not ask again. Replaces the entry in place: no reload, no new step in
	 * the browser's history, and anything else in the address stays.
	 */
	function clearInviteFromAddress() {
		const all = [...page.url.searchParams];
		const kept = all.filter(([key]) => key !== 'token' && key !== 'providerDomain');
		if (kept.length === all.length) return;
		const rest = new URLSearchParams(kept).toString();
		void goto(rest ? resolve(`/partners?${rest}`) : resolve('/partners'), {
			replaceState: true,
			keepFocus: true,
			noScroll: true
		});
	}

	/** The page's opening lines, where the keyboard goes when the panel closes. */
	let lead = $state<HTMLElement | null>(null);

	/**
	 * Take the panel away ("Not now", or "Close" once accepted). Its buttons
	 * go with it, so the keyboard is handed to the top of the page's own
	 * content instead of being left on a button that is gone.
	 */
	async function closeArrival() {
		arrival = null;
		await tick();
		lead?.focus();
	}

	// ── The contacts ────────────────────────────────────────────────────

	let contacts = $state<PartnerContactDto[]>([]);
	let contactsLoading = $state(true);
	let contactsFailure = $state<string | null>(null);
	// Contacts made on this page. A reading of the list that was already
	// on its way when one was accepted may not know them yet.
	let acceptedHere: PartnerContactDto[] = [];

	async function loadContacts() {
		contactsLoading = true;
		contactsFailure = null;
		try {
			const listed = await listPartnerContacts();
			contacts = acceptedHere.reduce<PartnerContactDto[]>(upsertContact, listed);
		} catch (e) {
			contactsFailure = partnerErrorMessage(e);
		} finally {
			contactsLoading = false;
		}
	}

	function onAccepted(contact: PartnerContactDto) {
		acceptedHere = upsertContact(acceptedHere, contact);
		contacts = upsertContact(contacts, contact);
	}

	function onRemoved(id: string) {
		acceptedHere = acceptedHere.filter((c) => c.id !== id);
		contacts = contacts.filter((c) => c.id !== id);
	}

	// Once, and only for someone who may use the page (see the top).
	let asked = false;
	$effect(() => {
		if (!signedIn || !available || asked) return;
		asked = true;
		void loadContacts();
	});
</script>

<svelte:head><title>{t('partners.title', 'Partner contacts')} · OxiNimbus</title></svelte:head>

<ContentSection title={t('partners.title', 'Partner contacts')}>
	{#if !signedIn}
		<!-- On the way to the sign-in page and back: ask the server nothing. -->
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if !available}
		<EmptyState
			icon="lock"
			title={t(
				'partners.unavailable_title',
				'Sharing with partner organizations is not available here'
			)}
			hint={t(
				'partners.unavailable_hint',
				'Ask your administrator if you need to work with people at another organization.'
			)}
		/>
	{:else}
		{#if arrival}
			{@const invite = arrival}
			<!-- Keyed: another invitation is another question, not this one's answer. -->
			{#key linkInviteKey(invite)}
				<PartnerInviteArrival
					{invite}
					onanswered={clearInviteFromAddress}
					onaccepted={onAccepted}
					onclose={() => void closeArrival()}
				/>
			{/key}
		{/if}

		<p class="muted partners__lead" bind:this={lead} tabindex="-1">
			{t(
				'partners.lead',
				'People at partner organizations that you can share files and folders with. You reach someone by invitation: one of you creates it, the other accepts it.'
			)}
		</p>

		<PartnerContactsCard
			{contacts}
			loading={contactsLoading}
			failure={contactsFailure}
			onretry={() => void loadContacts()}
			onremoved={onRemoved}
		/>
		<PartnerInvitesSection />
		<PartnerAcceptCard onaccepted={onAccepted} />
	{/if}
</ContentSection>

<style>
	.partners__lead {
		margin: 0;
	}
</style>
