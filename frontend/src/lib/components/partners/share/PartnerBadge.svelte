<script lang="ts">
	/**
	 * The small "Partner" mark beside a person who belongs to a partner
	 * organization.
	 *
	 * Why it exists: the share dialog shows such a person in three places
	 * (the search results, the queue of picks, the list of people with
	 * access), and in each one the reader has to see, before they act, that
	 * this is someone outside their own organization. One component keeps
	 * the three saying it the same way; three inline spans would drift, and
	 * the one that lost its mark would be the place a file leaves the
	 * organization unnoticed. "Shared by me" (`routes/shared`) carries it too,
	 * on the row or the lane of a share with such a person.
	 *
	 * `organization` is the hover text only. It comes from another
	 * organization and is set as text, never as markup.
	 */
	import { t } from '$lib/i18n/index.svelte';

	interface Props {
		/** The partner organization's name, where the row has no room to show it. */
		organization?: string;
	}
	let { organization }: Props = $props();
</script>

<span
	class="partner-badge"
	title={organization
		? t(
				'share.partner.badge_title',
				{ partner_name: organization },
				'At {{partner_name}}, a partner organization'
			)
		: undefined}>{t('share.partner.badge', 'Partner')}</span
>

<style>
	/* Same blue pill as the other identity marks (`UserVignette`'s initials
	   use the same pair), so it reads as "who this is", not as a warning. */
	.partner-badge {
		display: inline-flex;
		flex: none;
		align-items: center;
		padding: 0 var(--space-1-5);
		border-radius: var(--radius-full);
		background: var(--color-badge-blue-bg);
		color: var(--color-badge-blue-text);
		font-size: var(--text-xs);
		font-weight: var(--weight-medium);
		line-height: 1.5;
		white-space: nowrap;
	}
</style>
