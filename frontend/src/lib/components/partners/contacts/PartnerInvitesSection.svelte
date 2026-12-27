<script lang="ts">
	/**
	 * "Invite someone" and "Invitations waiting for an answer".
	 *
	 * Two cards, one component, because they share one fact: how many of
	 * the member's invitations are open. The list says "{n} of {max}", and
	 * at the limit the form's button is switched off with the reason beside
	 * it, instead of offering a click the server refuses.
	 *
	 * An invitation is a code for one person, good for 24 hours, working
	 * once. The member sends it by their own means; this server sends
	 * nothing to anyone. The code is shown once, in `PartnerInviteResult`,
	 * which takes the form's place until the member dismisses it: nothing on
	 * the card can replace it by accident before it was copied.
	 *
	 * Each card loads and fails on its own. The list of partners failing
	 * must not hide the open invitations, nor the other way round.
	 */
	import {
		createPartnerInvite,
		deletePartnerInvite,
		listPartnerChoices,
		listPartnerInvites,
		type NewPartnerInviteDto,
		type PartnerChoiceDto,
		type PartnerInviteDto
	} from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { onMount, tick } from 'svelte';
	import PartnerInviteResult from './PartnerInviteResult.svelte';
	import { inviteExpiryLabel } from './partnerContactsFormat';

	/** The longest note the server keeps. */
	const NOTE_MAX = 200;

	// ── The partners that can be invited ────────────────────────────────

	let choices = $state<PartnerChoiceDto[] | null>(null);
	let choicesFailure = $state<string | null>(null);
	/** The partner chosen in the form. */
	let partnerId = $state('');

	function choiceName(choice: PartnerChoiceDto): string {
		return choice.display_name.trim() || choice.host;
	}

	async function loadChoices() {
		choices = null;
		choicesFailure = null;
		try {
			const list = await listPartnerChoices();
			choices = list;
			if (!list.some((c) => c.id === partnerId)) partnerId = list[0]?.id ?? '';
		} catch (e) {
			choicesFailure = partnerErrorMessage(e);
		}
	}

	// ── The invitations nobody has answered yet ─────────────────────────

	let invites = $state<PartnerInviteDto[] | null>(null);
	let maxOpen = $state(0);
	let invitesFailure = $state<string | null>(null);
	// The list is read on arrival and again after each new invitation: an
	// older answer must not overwrite a newer one.
	const inviteLoads = latestRequest();
	// Deleted here while a reading was on its way: keep them out of it.
	let deleted: string[] = [];

	const openCount = $derived(invites?.length ?? 0);
	// Unknown (the list did not load) is not "at the limit": the server
	// still decides, and its refusal is shown under the form.
	const atLimit = $derived(invites !== null && maxOpen > 0 && openCount >= maxOpen);

	async function loadInvites() {
		const ctl = inviteLoads.next();
		invitesFailure = null;
		try {
			const answer = await listPartnerInvites();
			if (!inviteLoads.isCurrent(ctl)) return;
			invites = answer.invites.filter((i) => !deleted.includes(i.id));
			maxOpen = answer.max_open;
		} catch (e) {
			if (!inviteLoads.isCurrent(ctl)) return;
			invitesFailure = partnerErrorMessage(e);
		}
	}

	let deletingId = $state<string | null>(null);
	let deleteError = $state<string | null>(null);

	async function remove(invite: PartnerInviteDto) {
		deletingId = invite.id;
		deleteError = null;
		try {
			await deletePartnerInvite(invite.id);
			deleted = [...deleted, invite.id];
			invites = (invites ?? []).filter((i) => i.id !== invite.id);
		} catch (e) {
			deleteError = partnerErrorMessage(e);
		} finally {
			deletingId = null;
		}
	}

	// ── A new invitation ────────────────────────────────────────────────

	let note = $state('');
	const creating = useAsyncAction(partnerErrorMessage);
	/** The invitation just made, on screen until the member dismisses it. */
	let created = $state<{ invite: NewPartnerInviteDto; partnerName: string } | null>(null);

	async function submitCreate(e: SubmitEvent) {
		e.preventDefault();
		const partner = choices?.find((c) => c.id === partnerId);
		if (!partner || atLimit || creating.busy) return;
		const ok = await creating.run(async () => {
			const invite = await createPartnerInvite(partner.id, note);
			created = { invite, partnerName: choiceName(partner) };
		});
		if (!ok) return;
		note = '';
		await loadInvites();
	}

	/** The "Invite someone" heading, where the keyboard goes back to. */
	let inviteHeading = $state<HTMLElement | null>(null);

	/**
	 * The code was copied: its panel goes away, button included, and the
	 * form comes back. The keyboard goes to the card's heading, from where
	 * the next Tab is the form's first field, instead of being left on a
	 * button that is gone.
	 */
	async function dismissCreated() {
		created = null;
		await tick();
		inviteHeading?.focus();
	}

	onMount(() => {
		void loadChoices();
		void loadInvites();
	});
</script>

<section class="section-card" data-testid="partner-invite-card">
	<h2 bind:this={inviteHeading} tabindex="-1">{t('partners.invite_title', 'Invite someone')}</h2>

	{#if created}
		<PartnerInviteResult
			invite={created.invite}
			partnerName={created.partnerName}
			ondismiss={() => void dismissCreated()}
		/>
	{:else if choicesFailure}
		<p
			class="section-result section-result--error"
			role="alert"
			data-testid="partner-invite-choices-error"
		>
			{choicesFailure}
		</p>
		<div class="section-card__actions">
			<Button
				small
				onclick={() => void loadChoices()}
				data-testid="partner-invite-choices-retry-btn"
			>
				{t('common.retry', 'Try Again')}
			</Button>
		</div>
	{:else if choices === null}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if choices.length === 0}
		<p class="muted" data-testid="partner-invite-no-partners">
			{t(
				'partners.invite_no_partners',
				'Your administrator has not approved any partner organization yet.'
			)}
		</p>
	{:else}
		<p class="muted partner-invites__lead">
			{t(
				'partners.invite_lead',
				'Create an invitation for one person at a partner organization. You send it to them yourself. It is valid for 24 hours and works once.'
			)}
		</p>
		<form class="section-form" data-testid="partner-invite-form" onsubmit={submitCreate}>
			<label>
				<span>{t('partners.invite_partner_label', 'Partner organization')}</span>
				<select
					bind:value={partnerId}
					disabled={creating.busy}
					data-testid="partner-invite-partner"
					onchange={creating.clearError}
				>
					{#each choices as choice (choice.id)}
						<option value={choice.id}>
							{choice.display_name.trim() ? `${choice.display_name} (${choice.host})` : choice.host}
						</option>
					{/each}
				</select>
			</label>
			<label>
				<span>
					{t('partners.invite_note_label', 'Who is it for? Only you see this')}
					({t('common.optional', 'optional')})
				</span>
				<input
					type="text"
					maxlength={NOTE_MAX}
					autocomplete="off"
					bind:value={note}
					disabled={creating.busy}
					data-testid="partner-invite-note"
					oninput={creating.clearError}
				/>
			</label>
			{#if atLimit}
				<p class="section-result section-result--warn" data-testid="partner-invite-limit-note">
					{t(
						'partners.invite_limit',
						{ max: maxOpen },
						'You have reached the most invitations you can have waiting for an answer ({{max}}). Delete one below, or wait until one is accepted or expires.'
					)}
				</p>
			{/if}
			{#if creating.error}
				<p
					class="section-result section-result--error"
					role="alert"
					data-testid="partner-invite-error"
				>
					{creating.error}
				</p>
			{/if}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					icon="plus"
					disabled={creating.busy || atLimit}
					data-testid="partner-invite-create-btn"
				>
					{creating.busy
						? t('partners.invite_creating', 'Creating…')
						: t('partners.invite_create', 'Create invitation')}
				</Button>
			</div>
		</form>
	{/if}
</section>

<section class="section-card partner-invites" data-testid="partner-invites-card">
	<h2>
		{t('partners.invites_title', 'Invitations waiting for an answer')}
		{#if invites !== null && !invitesFailure && maxOpen > 0}
			<span class="partner-invites__count" data-testid="partner-invites-count">
				{t('partners.invites_count', { count: openCount, max: maxOpen }, '{{count}} of {{max}}')}
			</span>
		{/if}
	</h2>

	{#if invitesFailure}
		<p
			class="section-result section-result--error"
			role="alert"
			data-testid="partner-invites-error"
		>
			{invitesFailure}
		</p>
		<div class="section-card__actions">
			<Button small onclick={() => void loadInvites()} data-testid="partner-invites-retry-btn">
				{t('common.retry', 'Try Again')}
			</Button>
		</div>
	{:else if invites === null}
		<p class="muted">{t('common.loading', 'Loading…')}</p>
	{:else if invites.length === 0}
		<p class="muted" data-testid="partner-invites-empty">
			{t('partners.invites_empty', 'No invitation is waiting for an answer.')}
		</p>
	{:else}
		{#snippet noteCell(i: PartnerInviteDto)}
			{#if i.note.trim()}
				<span class="partner-invites__note">{i.note}</span>
			{:else}
				<span class="muted">{t('partners.invite_no_note', 'No note')}</span>
			{/if}
		{/snippet}

		{#snippet partnerCell(i: PartnerInviteDto)}
			<div class="partner-invites__stack">
				{#if i.partner_name.trim()}
					<span>{i.partner_name}</span>
				{/if}
				<span class="muted">{i.partner_host}</span>
			</div>
		{/snippet}

		{#snippet expiresCell(i: PartnerInviteDto)}
			<span class="muted">{inviteExpiryLabel(i.expires_at)}</span>
		{/snippet}

		{#snippet actionsCell(i: PartnerInviteDto)}
			<ConfirmButton
				class="btn btn-secondary btn-sm"
				title={t('partners.invite_delete_title', 'Delete this invitation')}
				disabled={deletingId === i.id}
				data-testid={`partner-invite-delete-${i.id}`}
				onconfirm={() => void remove(i)}>{t('common.delete', 'Delete')}</ConfirmButton
			>
		{/snippet}

		<DataTable
			variant="partner-invites"
			rows={invites}
			rowKey={(i) => i.id}
			rowTestId={(i) => `partner-invite-${i.id}`}
			testId="partner-invites-table"
			columns={[
				{
					area: 'note',
					label: t('partners.col_note', 'Who it is for'),
					cell: noteCell,
					unlabelled: true
				},
				{ area: 'org', label: t('partners.col_partner', 'Partner'), cell: partnerCell },
				{ area: 'expires', label: t('partners.col_expires', 'Expires'), cell: expiresCell },
				{
					area: 'actions',
					label: t('partners.col_actions', 'Actions'),
					cell: actionsCell,
					unlabelled: true
				}
			]}
		/>

		<p class="muted partner-invites__foot">
			{t(
				'partners.invite_delete_note',
				'An invitation leaves this list when it is accepted or when it expires. If you delete one, its code stops working.'
			)}
		</p>
		{#if deleteError}
			<p
				class="section-result section-result--error"
				role="alert"
				data-testid="partner-invite-delete-error"
			>
				{deleteError}
			</p>
		{/if}
	{/if}
</section>

<style>
	.partner-invites__lead {
		margin: 0 0 var(--space-3);
	}

	/* "2 of 5" after the heading: part of it, but quieter. */
	.partner-invites__count {
		margin-inline-start: var(--space-2);
		color: var(--color-text-muted);
		font-size: var(--text-sm);
		font-weight: var(--weight-normal);
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}

	.partner-invites__stack {
		display: flex;
		flex-direction: column;
		min-width: 0;
		overflow-wrap: break-word;
	}

	.partner-invites__note {
		font-weight: var(--weight-semibold);
		overflow-wrap: break-word;
	}

	.partner-invites__foot {
		margin: var(--space-3) 0 0;
	}
</style>
