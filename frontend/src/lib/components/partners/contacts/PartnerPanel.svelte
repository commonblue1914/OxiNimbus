<script lang="ts">
	/**
	 * The highlighted panel of the "Partner contacts" page: something that
	 * waits for the person and stays until they answer it.
	 *
	 * Two things on the page are like that: an invitation that arrived by
	 * link, and a new invitation whose code is shown this once. They are one
	 * component so they look alike and keep their buttons in the same place.
	 * `Banner` was not reused because it is text only (no room for buttons
	 * or a field), and the page's cards are too quiet for something the
	 * person must not scroll past.
	 *
	 * The title and everything in the body is rendered as text by the
	 * caller; this component adds no markup of its own to it.
	 */
	import { onMount, type Snippet } from 'svelte';
	import Icon from '$lib/icons/Icon.svelte';

	interface Props {
		title: string;
		/** Icon-registry name shown before the title. */
		icon?: string;
		/** `info`: waiting for an answer. `success`: it went through. */
		tone?: 'info' | 'success';
		/** Inside a card that already has the section's heading. */
		nested?: boolean;
		/**
		 * Take the keyboard when the panel appears. For a panel that takes
		 * the place of what the person just pressed (a form's button, a
		 * question's own buttons): that element is gone, so without this the
		 * keyboard is left on nothing and a screen reader says nothing of
		 * what appeared. Not for a panel that is there when the page opens.
		 */
		focusOnMount?: boolean;
		testid?: string;
		children: Snippet;
		/** The panel's buttons, at the trailing edge. */
		actions?: Snippet;
	}

	let {
		title,
		icon,
		tone = 'info',
		nested = false,
		focusOnMount = false,
		testid,
		children,
		actions
	}: Props = $props();

	let panel = $state<HTMLElement | null>(null);

	onMount(() => {
		if (focusOnMount) panel?.focus();
	});
</script>

<!-- `tabindex="-1"`: reachable by `focus()` (see `focusOnMount`), never a
     stop of its own when tabbing through the page. -->
<section
	bind:this={panel}
	class="partner-panel partner-panel--{tone}"
	aria-label={title}
	tabindex="-1"
	data-testid={testid}
>
	<svelte:element this={nested ? 'h3' : 'h2'} class="partner-panel__title">
		{#if icon}<Icon name={icon} />{/if}
		<span>{title}</span>
	</svelte:element>
	<div class="partner-panel__body">
		{@render children()}
	</div>
	{#if actions}
		<!-- The shared commit row: trailing edge, in either writing direction
		     (docs/architecture/ui-conventions.md). -->
		<div class="section-card__actions">
			{@render actions()}
		</div>
	{/if}
</section>

<style>
	.partner-panel {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-4) var(--space-5);
		border: 1px solid var(--color-info-border);
		border-inline-start-width: 4px;
		border-radius: var(--radius-xl);
		background: var(--color-info-bg);
		color: var(--color-text);
	}

	.partner-panel--success {
		border-color: var(--color-success-border);
		background: var(--color-success-bg);
	}

	.partner-panel__title {
		display: flex;
		align-items: baseline;
		gap: var(--space-2);
		margin: 0;
		font-size: var(--text-md);
		font-weight: var(--weight-semibold);
		color: var(--color-text-heading);
		/* An organization's address is one long word. */
		overflow-wrap: anywhere;
	}

	.partner-panel__body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-width: 0;
	}

	.partner-panel__body :global(p) {
		margin: 0;
	}
</style>
