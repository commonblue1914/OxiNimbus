<script lang="ts">
	/**
	 * A new invitation, shown this once: the code to send, the link when
	 * the partner offers one, until when it can be accepted, and what to do
	 * with it.
	 *
	 * **The code cannot be shown again.** The server keeps only a
	 * fingerprint of it, so this panel is the one place it ever appears.
	 * The panel therefore says so in plain words and stays until the person
	 * dismisses it; the card that renders it puts nothing else in its way.
	 *
	 * **The link is text to copy, never a link to follow.** It leads to the
	 * partner's server and is meant for the invited person, not for the
	 * member reading this. It is built from what the partner's server
	 * published about itself, so it is shown only when it is an ordinary web
	 * address (`isWebLink`); otherwise the code alone is offered, which
	 * always works.
	 */
	import type { NewPartnerInviteDto } from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { copyText } from '$lib/utils/clipboard';
	import PartnerPanel from './PartnerPanel.svelte';
	import { inviteExpiryLabel, isWebLink } from './partnerContactsFormat';

	interface Props {
		invite: NewPartnerInviteDto;
		/** The partner organization's name, as the member chose it in the form. */
		partnerName: string;
		ondismiss: () => void;
	}

	let { invite, partnerName, ondismiss }: Props = $props();

	const uid = $props.id();
	const link = $derived(isWebLink(invite.accept_link) ? invite.accept_link.trim() : null);
	const expires = $derived(inviteExpiryLabel(invite.expires_at));
</script>

<PartnerPanel
	nested
	focusOnMount
	icon="paper-plane"
	title={t(
		'partners.result_title',
		{ partner: partnerName },
		'Your invitation for someone at {{partner}}'
	)}
	testid="partner-invite-result"
>
	<p class="invite-result__once" data-testid="partner-invite-result-once">
		{t('partners.result_once', 'Copy it now. The code cannot be shown again.')}
	</p>

	<div class="invite-result__item">
		<label class="invite-result__label" for="{uid}-code">
			{t('partners.code_label', 'Invitation code')}
		</label>
		<div class="invite-result__row">
			<input
				id="{uid}-code"
				class="invite-result__value section-mono"
				type="text"
				readonly
				value={invite.invite_code}
				data-testid="partner-invite-result-code"
				onfocus={(e) => e.currentTarget.select()}
			/>
			<Button
				small
				icon="copy"
				title={t('partners.result_code_copy', 'Copy the invitation code')}
				onclick={() => void copyText(invite.invite_code)}
				data-testid="partner-invite-result-code-copy"
			>
				{t('common.copy', 'Copy')}
			</Button>
		</div>
	</div>

	{#if link}
		<div class="invite-result__item">
			<span class="invite-result__label">
				{t(
					'partners.result_link_label',
					'Or send this link. It opens their cloud with the code filled in.'
				)}
			</span>
			<div class="invite-result__row">
				<!-- Text, not an anchor: see the note at the top. -->
				<span
					class="invite-result__value invite-result__value--text section-mono"
					data-testid="partner-invite-result-link">{link}</span
				>
				<Button
					small
					icon="copy"
					title={t('partners.result_link_copy', 'Copy the link')}
					onclick={() => void copyText(link)}
					data-testid="partner-invite-result-link-copy"
				>
					{t('common.copy', 'Copy')}
				</Button>
			</div>
		</div>
	{/if}

	<p data-testid="partner-invite-result-expires">
		{t('partners.result_expires', { when: expires }, 'It is valid for 24 hours, until {{when}}.')}
	</p>
	<p>
		{t(
			'partners.result_instruction',
			'Send this to the person yourself, for example by email. They enter the code in their own cloud, on the page for partner contacts. It works once.'
		)}
	</p>

	{#snippet actions()}
		<Button variant="primary" onclick={ondismiss} data-testid="partner-invite-result-done-btn">
			{t('partners.result_done', 'I have copied it')}
		</Button>
	{/snippet}
</PartnerPanel>

<style>
	.invite-result__once {
		font-weight: var(--weight-semibold);
		color: var(--color-text-heading);
	}

	.invite-result__item {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-width: 0;
	}

	.invite-result__label {
		font-size: var(--text-sm);
		color: var(--color-text-secondary);
	}

	/* The value takes the row and the button keeps its size; on a narrow
	   panel the button wraps under the value instead of squeezing it. */
	.invite-result__row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.invite-result__value {
		flex: 1 1 16rem;
		min-width: 0;
	}

	.invite-result__value--text {
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-input);
		font-size: var(--text-sm);
		/* An address is one long word: wrap it, and let it be selected whole. */
		overflow-wrap: anywhere;
		user-select: all;
	}
</style>
