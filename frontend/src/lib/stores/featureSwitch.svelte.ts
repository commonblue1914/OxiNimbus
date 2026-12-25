/**
 * One organization switch a member's web app needs to know about (secure
 * view, comments): its value, asked of the server once at a time.
 *
 * Extracted when comments became the second switch with the same needs as
 * secure view's: several surfaces read it, an administrator changes it, a
 * lookup must not land after a logout, and overlapping callers must share
 * one request. Two hand-copied stores would drift on exactly those points.
 *
 * Callers `refresh()` when they are about to rely on it (opening a dialog
 * or a viewer): the switch can change under an open tab, and the request is
 * one small GET. A failed lookup reads as OFF: hiding a feature the server
 * would allow is harmless, offering one it then refuses is not, and the
 * server is the authority either way.
 */
export class FeatureSwitchStore {
	enabled = $state(false);
	private inflight: Promise<boolean> | null = null;
	// Bumped by `reset()` so a lookup started for the previous user cannot
	// land after a logout.
	private gen = 0;

	constructor(private readonly lookup: () => Promise<boolean>) {}

	refresh(): Promise<boolean> {
		if (this.inflight) return this.inflight;
		const gen = this.gen;
		const run = (async () => {
			let on: boolean;
			try {
				on = await this.lookup();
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
