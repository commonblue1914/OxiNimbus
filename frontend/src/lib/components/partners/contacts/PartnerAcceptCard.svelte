<script lang="ts">
	/**
	 * "Accept an invitation": the box for a code that someone at a partner
	 * organization sent.
	 *
	 * The other way an invitation arrives is a link, which the page shows
	 * in its own panel (`PartnerInviteArrival`). Either way, nothing is sent
	 * until the person presses Accept.
	 *
	 * A refusal is the server's own sentence and is shown under the field,
	 * with the code left in it so a mistyped one can be corrected. On
	 * success the field is emptied and the card says who the new contact
	 * is; the page adds them to the list.
	 */
	import { acceptPartnerInvite, type PartnerContactDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { nowContactMessage } from './partnerContactsFormat';

	interface Props {
		/** The invitation went through: this person is a contact now. */
		onaccepted: (contact: PartnerContactDto) => void;
	}

	let { onaccepted }: Props = $props();

	const uid = $props.id();
	let code = $state('');
	const accepting = useAsyncAction(partnerErrorMessage);
	/** The contact the last accepted code made, until the field is used again. */
	let accepted = $state<PartnerContactDto | null>(null);

	function edited() {
		accepting.clearError();
		accepted = null;
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		const inviteCode = code.trim();
		if (!inviteCode || accepting.busy) return;
		accepted = null;
		await accepting.run(async () => {
			const made = await acceptPartnerInvite({ inviteCode });
			accepted = made;
			code = '';
			onaccepted(made);
		});
	}
</script>

<section class="section-card" data-testid="partner-accept-card">
	<h2>{t('partners.accept_title', 'Accept an invitation')}</h2>
	<p class="muted partner-accept__lead">
		{t(
			'partners.accept_lead',
			'Did someone at a partner organization send you an invitation code? Paste it here. The two of you become contacts and can share files and folders with each other.'
		)}
	</p>
	<form class="section-form" data-testid="partner-accept-form" onsubmit={submit}>
		<label>
			<span>{t('partners.code_label', 'Invitation code')}</span>
			<input
				type="text"
				class="section-mono"
				class:form-input--invalid={accepting.error !== null}
				autocomplete="off"
				autocapitalize="off"
				spellcheck="false"
				bind:value={code}
				disabled={accepting.busy}
				aria-invalid={accepting.error ? 'true' : undefined}
				aria-describedby={accepting.error ? `${uid}-error` : undefined}
				data-testid="partner-accept-code"
				oninput={edited}
			/>
		</label>
		{#if accepting.error}
			<p
				class="form-error partner-accept__error"
				id="{uid}-error"
				role="alert"
				data-testid="partner-accept-error"
			>
				{accepting.error}
			</p>
		{/if}
		{#if accepted}
			<p class="section-result section-result--ok" role="status" data-testid="partner-accept-done">
				{nowContactMessage(accepted)}
			</p>
		{/if}
		<div class="section-card__actions">
			<Button
				variant="primary"
				type="submit"
				disabled={accepting.busy || code.trim() === ''}
				data-testid="partner-accept-btn"
			>
				{accepting.busy ? t('partners.accepting', 'Accepting…') : t('partners.accept', 'Accept')}
			</Button>
		</div>
	</form>
</section>

<style>
	.partner-accept__lead {
		margin: 0 0 var(--space-3);
	}

	/* Directly under the field: the form's own gap is the spacing. */
	.partner-accept__error {
		margin: 0;
	}
</style>
