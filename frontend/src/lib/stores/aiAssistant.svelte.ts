/**
 * Whether this organization has set up the built-in AI assistant.
 *
 * The sidebar shows the assistant only where there is one: the operator's
 * flag (`serverConfig.features.ai_assistant`) is on for every server by
 * default, and a link that leads every organization to "nothing here"
 * would be noise. A failed lookup reads as off; the page itself asks
 * again. Behaviour: `FeatureSwitchStore`.
 */
import { fetchAiAssistant } from '$lib/api/endpoints/aiAssistant';
import { FeatureSwitchStore } from './featureSwitch.svelte';

export const aiAssistant = new FeatureSwitchStore(async () => (await fetchAiAssistant()).enabled);
