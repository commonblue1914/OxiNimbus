/**
 * The Office editors this organization uses, and what each opens.
 *
 * The file viewer, the files page's menu and "New document" all ask the same
 * question about a file name. They `ensure()` when they are about to rely on
 * the answer: an administrator can change it under an open tab, so it is
 * asked again after [`FRESH_MS`], and one request serves everyone waiting.
 *
 * A failed lookup keeps the last answer. Without one nothing is offered:
 * until M4 a guessed list of extensions stood in, so a server WITHOUT an
 * editor opened every .docx in one, showed an error, and closed the viewer
 * with its Download button.
 */
import { untrack } from 'svelte';
import {
	fetchOfficeEditors,
	type OfficeAction,
	type OfficeEditorDto,
	type OfficeEditorsDto
} from '$lib/api/endpoints/wopi';

const FRESH_MS = 60_000;

const extensionOf = (fileName: string) => {
	const dot = fileName.lastIndexOf('.');
	return dot < 0 ? '' : fileName.slice(dot + 1).toLowerCase();
};

class OfficeEditorsStore {
	offer = $state.raw<OfficeEditorsDto | null>(null);
	private askedAt = 0;
	private inflight: Promise<void> | null = null;
	// Bumped by `reset()` so a lookup started for the previous user cannot
	// land after a logout.
	private gen = 0;

	/**
	 * Ask the server unless it answered a moment ago. Never throws.
	 *
	 * Untracked: called from an `$effect` it would otherwise run that effect
	 * again when the answer arrives, and the viewer's effect fetches the file.
	 */
	ensure(): Promise<void> {
		return untrack(() => {
			if (this.offer && Date.now() - this.askedAt < FRESH_MS) return Promise.resolve();
			return this.refresh();
		});
	}

	refresh(): Promise<void> {
		if (this.inflight) return this.inflight;
		const gen = this.gen;
		const run = (async () => {
			let offer = this.offer;
			try {
				offer = await fetchOfficeEditors();
			} catch {
				/* keep the last answer */
			}
			if (gen === this.gen) {
				this.offer = offer;
				this.askedAt = Date.now();
				this.inflight = null;
			}
		})();
		this.inflight = run;
		return run;
	}

	/** The editors that do `action` with a file of this name, default first. */
	able(fileName: string, action: OfficeAction): OfficeEditorDto[] {
		const ext = extensionOf(fileName);
		return (this.offer?.editors ?? []).filter((e) => e.extensions[ext]?.includes(action));
	}

	/** The editors that show a file of this name at all, default first. */
	opening(fileName: string): OfficeEditorDto[] {
		const ext = extensionOf(fileName);
		return (this.offer?.editors ?? []).filter((e) =>
			e.extensions[ext]?.some((a) => a === 'edit' || a === 'view')
		);
	}

	reset(): void {
		this.offer = null;
		this.askedAt = 0;
		this.inflight = null;
		this.gen++;
	}
}

export const officeEditors = new OfficeEditorsStore();
