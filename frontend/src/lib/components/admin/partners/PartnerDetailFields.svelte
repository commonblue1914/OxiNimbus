<script lang="ts">
	/**
	 * The two things an administrator decides about a partner besides its
	 * address: the name members see, and the day the approval ends on its
	 * own.
	 *
	 * Its own component because the "Add a partner" form and the edit dialog
	 * both ask for exactly these, and two copies of a field drift: one gains
	 * a hint or a limit and the other does not. It renders bare `<label>`s,
	 * so they lay out as direct children of the caller's `.section-form`.
	 */
	import { t } from '$lib/i18n/index.svelte';

	interface Props {
		name: string;
		/** The end date as the date field holds it: `YYYY-MM-DD`, or `''` for none. */
		endDay: string;
		/**
		 * The edit dialog replaces the name, so it cannot be empty there. When
		 * adding, an empty name means "what the partner's server calls itself".
		 */
		nameRequired?: boolean;
		/** Earliest day the picker offers (`YYYY-MM-DD`). */
		minDay?: string;
		disabled?: boolean;
		/** Fields get `{testIdPrefix}-name` and `{testIdPrefix}-end`. */
		testIdPrefix: string;
		/** A field changed: the caller clears its stale error. */
		oninput?: () => void;
	}

	let {
		name = $bindable(),
		endDay = $bindable(),
		nameRequired = false,
		minDay,
		disabled = false,
		testIdPrefix,
		oninput
	}: Props = $props();
</script>

<label>
	<span>
		{t('admin.partners.field_name', 'Name shown to members')}
		{#if !nameRequired}({t('common.optional', 'optional')}){/if}
	</span>
	<input
		type="text"
		autocomplete="off"
		bind:value={name}
		required={nameRequired}
		{disabled}
		data-testid={`${testIdPrefix}-name`}
		{oninput}
	/>
	{#if !nameRequired}
		<span class="muted">
			{t(
				'admin.partners.field_name_hint',
				"Leave empty to use the name the partner's server gives itself."
			)}
		</span>
	{/if}
</label>
<label>
	<span>{t('admin.partners.field_end', 'End date')} ({t('common.optional', 'optional')})</span>
	<input
		type="date"
		class="partner-fields__date"
		bind:value={endDay}
		min={minDay}
		{disabled}
		data-testid={`${testIdPrefix}-end`}
		{oninput}
	/>
	<span class="muted">
		{t(
			'admin.partners.field_end_hint',
			'Sharing with this partner stops at the end of that day. Leave empty for no end date.'
		)}
	</span>
</label>

<style>
	/* The section sheet and the dialog both style text fields and leave date
	   fields alone, so this one is dressed here to sit beside them. It keeps
	   its own width: a date stretched across a form reads as a text field. */
	.partner-fields__date {
		align-self: flex-start;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-input);
		color: var(--color-text);
		font: inherit;
		font-size: var(--text-base);
	}

	.partner-fields__date:focus-visible {
		outline: 2px solid var(--color-focus-ring);
		outline-offset: 1px;
	}
</style>
