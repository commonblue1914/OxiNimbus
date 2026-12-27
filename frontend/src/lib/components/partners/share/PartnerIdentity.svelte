<script lang="ts">
	/**
	 * A person at a partner organization, on a share that exists: the name
	 * with the "Partner" mark, over the organization.
	 *
	 * Why it exists: two screens list who has access, the share dialog and
	 * "Shared by me" (there on a row and on a lane), and each drew such a
	 * person with its own copy of this markup, from the caller's contacts.
	 * One component, so they cannot come to show different things.
	 *
	 * Whether the subject IS such a person is not decided here: the grant
	 * says so (`is_partner`). `contact` is the caller's own contact for them,
	 * where there is one, and gives the name and the organization as the
	 * contacts page shows them. There is none once the contact was removed
	 * (the share stays), or when a colleague made the share. The name then
	 * comes from the account the share points at, for whoever may see that
	 * account, and the organization is its address. Never the account's email:
	 * it is made up and reaches nobody.
	 *
	 * Drawn like `UserVignette`, which shows a colleague: a circle, then a
	 * name over a muted, smaller line, so the names in a list line up. The
	 * circle takes its size from `--uv-avatar-size`, as the vignette's does.
	 * The organization is a line of text and not the mark's hover text, which
	 * neither a finger nor a keyboard can reach.
	 *
	 * Text only: the name and the organization were written by another
	 * organization.
	 */
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import type { PartnerContactDto } from '$lib/api/endpoints/partners';
	import { resolveUser, type ResolvedUser } from '$lib/api/endpoints/users';
	import {
		contactLabel,
		contactPartnerLabel
	} from '$lib/components/partners/contacts/partnerContactsFormat';
	import PartnerBadge from './PartnerBadge.svelte';

	interface Props {
		/** The grant's subject. */
		userId: string;
		/** The caller's contact for this person, if there is one. */
		contact?: PartnerContactDto;
		/** Goes on the name; the organization's is `{testId}-org`. */
		testId: string;
		/** A line of its own under the organization, e.g. that sharing is paused. */
		note?: string;
	}
	let { userId, contact, testId, note }: Props = $props();

	/** `undefined` until the lookup answered, `null` when there is nothing
	 *  to see. */
	let account = $state<ResolvedUser | null>();
	$effect(() => {
		account = undefined;
		if (contact) return;
		let alive = true;
		void resolveUser(userId).then((u) => {
			if (alive) account = u;
		});
		return () => {
			alive = false;
		};
	});

	const name = $derived.by(() => {
		if (contact) return contactLabel(contact);
		if (account === undefined) return '';
		return (
			account?.partner?.name || t('share.partner.unnamed', 'Someone at a partner organization')
		);
	});
	const organization = $derived(
		contact ? contactPartnerLabel(contact) : (account?.partner?.host ?? '')
	);
</script>

<span class="partner-identity__avatar"><Icon name="building-circle-check" /></span>
<span class="partner-identity">
	<span class="partner-identity__who">
		<span class="partner-identity__name" data-testid={testId}>{name}</span>
		<PartnerBadge />
	</span>
	{#if organization}
		<span class="partner-identity__org" data-testid={`${testId}-org`}>{organization}</span>
	{/if}
	{#if note}<span class="partner-identity__note">{note}</span>{/if}
</span>

<style>
	.partner-identity__avatar {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex: none;
		width: var(--uv-avatar-size, 32px);
		height: var(--uv-avatar-size, 32px);
		border-radius: 50%;
		background: var(--color-bg-muted);
		color: var(--color-text-secondary);
		font-size: calc(var(--uv-avatar-size, 32px) * 0.45);
	}

	.partner-identity {
		display: flex;
		flex: 1;
		flex-direction: column;
		min-width: 0;
	}

	/* Wraps, so that where the two do not fit on one line the mark goes under
	   the name instead of squeezing it: the mark does not shrink, and the row
	   of a dialog on a phone leaves this column little width. */
	.partner-identity__who {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 var(--space-2);
		min-width: 0;
	}

	.partner-identity__name,
	.partner-identity__org {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.partner-identity__org,
	.partner-identity__note {
		color: var(--color-text-muted);
		font-size: var(--text-xs);
	}
</style>
