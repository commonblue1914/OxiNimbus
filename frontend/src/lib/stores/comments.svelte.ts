/**
 * Whether this organization has comments and suggested edits turned on (on
 * unless an administrator turned them off).
 *
 * The file viewer shows its Comments button by it, the share dialog offers
 * "Can comment" by it, and the administrator's switch changes it. A failed
 * lookup reads as off; the server answers 403 while the switch is off.
 * Behaviour: `FeatureSwitchStore`.
 */
import { fetchCommentsStatus } from '$lib/api/endpoints/comments';
import { FeatureSwitchStore } from './featureSwitch.svelte';

export const commentsFeature = new FeatureSwitchStore(() => fetchCommentsStatus());
