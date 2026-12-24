/**
 * Whether this organization has secure view (view-only sharing with
 * watermarked pages) turned on.
 *
 * Two surfaces offer the secure-viewer role — the share dialog and the
 * "Shared by me" page — and the administrator's switch changes it; one
 * store keeps them from each asking in their own way and disagreeing.
 * Callers `refresh()` when they are about to offer roles (opening a dialog,
 * loading a page): the switch can change under an open tab, and the
 * request is one small GET.
 *
 * A failed lookup reads as off. Offering one role fewer is harmless; the
 * server is the authority either way and refuses a secure-viewer grant
 * while the switch is off (409).
 */
import { fetchSecureViewStatus } from '$lib/api/endpoints/secureView';

class SecureViewStore {
	enabled = $state(false);
	private inflight: Promise<boolean> | null = null;
	// Bumped by `reset()` so a lookup started for the previous user cannot
	// land after a logout.
	private gen = 0;

	refresh(): Promise<boolean> {
		if (this.inflight) return this.inflight;
		const gen = this.gen;
		const run = (async () => {
			let on: boolean;
			try {
				on = await fetchSecureViewStatus();
			} catch {
				on = false;
			}
			if (gen === this.gen) {
				this.enabled = on;
				this.inflight = null;
			}
			return on;
		})();
		this.inflight = run;
		return run;
	}

	/** The administrator just changed the switch: no need to ask again. */
	set(on: boolean): void {
		this.enabled = on;
	}

	reset(): void {
		this.enabled = false;
		this.inflight = null;
		this.gen++;
	}
}

export const secureView = new SecureViewStore();
