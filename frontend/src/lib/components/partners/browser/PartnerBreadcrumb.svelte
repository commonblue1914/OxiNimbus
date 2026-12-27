<script lang="ts">
	/**
	 * The trail above a partner's share: back to "Shared with me", the
	 * share's name, then each folder down to the one on screen.
	 *
	 * Not `FolderBreadcrumb`: that one asks this server for a folder's
	 * ancestors by id, and nothing inside a partner's share has an id here.
	 * The trail is already in the address, so this draws it from the names
	 * alone and asks nobody. It borrows the same global `breadcrumb-*`
	 * styles so the two read as one control.
	 *
	 * The names come from the partner. They are rendered as text, and each
	 * goes into a link encoded by itself (`partnerShareParams`).
	 */
	import { resolve } from '$app/paths';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { PARTNER_SHARE_ROUTE, partnerShareParams } from './partnerShares';

	interface Props {
		shareId: string;
		/** The share's own name: the first crumb. */
		shareName: string;
		/** The folders below the share's top, top first. */
		names: readonly string[];
	}

	let { shareId, shareName, names }: Props = $props();
</script>

<nav
	class="breadcrumb"
	aria-label={t('breadcrumb.aria', 'Breadcrumb')}
	data-testid="partner-breadcrumb"
>
	<a
		href={resolve('/shared-with-me')}
		class="breadcrumb-item breadcrumb-home breadcrumb-link"
		title={t('nav.shared_with_me', 'Shared with me')}
		aria-label={t('nav.shared_with_me', 'Shared with me')}
		data-testid="partner-breadcrumb-home"
	>
		<Icon name="oxiimport" />
	</a>
	<span class="breadcrumb-separator">&gt;</span>
	<a
		href={resolve(PARTNER_SHARE_ROUTE, partnerShareParams(shareId))}
		class="breadcrumb-item breadcrumb-link"
		class:breadcrumb-current={names.length === 0}
		aria-current={names.length === 0 ? 'page' : undefined}
		data-testid="partner-breadcrumb-top"
	>
		{shareName}
	</a>
	{#each names as name, i (i)}
		{@const isLeaf = i === names.length - 1}
		<span class="breadcrumb-separator">&gt;</span>
		<a
			href={resolve(PARTNER_SHARE_ROUTE, partnerShareParams(shareId, names.slice(0, i + 1)))}
			class="breadcrumb-item breadcrumb-link"
			class:breadcrumb-current={isLeaf}
			aria-current={isLeaf ? 'page' : undefined}
			data-testid={`partner-breadcrumb-${i}`}
		>
			{name}
		</a>
	{/each}
</nav>
