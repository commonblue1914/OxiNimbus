/**
 * Whether this organization has secure view (view-only sharing with
 * watermarked pages) turned on.
 *
 * Two surfaces offer the secure-viewer role — the share dialog and the
 * "Shared by me" page — and the administrator's switch changes it; one
 * store keeps them from each asking in their own way and disagreeing.
 * A failed lookup reads as off: offering one role fewer is harmless; the
 * server refuses a secure-viewer grant while the switch is off (409).
 * Behaviour: `FeatureSwitchStore`.
 */
import { fetchSecureViewStatus } from '$lib/api/endpoints/secureView';
import { FeatureSwitchStore } from './featureSwitch.svelte';

export const secureView = new FeatureSwitchStore(() => fetchSecureViewStatus());
