<script lang="ts">
	/**
	 * A text to take somewhere else: a labelled read-only field with a Copy
	 * button. Focusing the field selects all of it, for whoever copies by
	 * hand.
	 *
	 * Styles itself, because it is used inside a card and inside a dialog, and
	 * the section stylesheet reaches only the first.
	 */
	import Button from '$lib/components/Button.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { copyText } from '$lib/utils/clipboard';

	interface Props {
		label: string;
		value: string;
		/** On the field; the button gets it with `-copy` added. */
		'data-testid': string;
	}

	let { label, value, 'data-testid': testid }: Props = $props();

	const uid = $props.id();
</script>

<div class="copy-field">
	<label class="copy-field__label" for={uid}>{label}</label>
	<div class="copy-field__row">
		<input
			id={uid}
			class="copy-field__value section-mono"
			type="text"
			readonly
			{value}
			data-testid={testid}
			onfocus={(e) => e.currentTarget.select()}
		/>
		<Button
			small
			icon="copy"
			title={t('common.copy_named', { what: label }, 'Copy: {{what}}')}
			data-testid="{testid}-copy"
			onclick={() => void copyText(value)}
		>
			{t('common.copy', 'Copy')}
		</Button>
	</div>
</div>

<style>
	.copy-field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-width: 0;
	}

	.copy-field__label {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
	}

	/* The button wraps under the field on a narrow card instead of
	   squeezing it. */
	.copy-field__row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.copy-field__value {
		flex: 1 1 16rem;
		min-width: 0;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-input);
		color: var(--color-text);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
	}

	.copy-field__value:focus-visible {
		outline: 2px solid var(--color-focus-ring);
		outline-offset: 1px;
	}
</style>
