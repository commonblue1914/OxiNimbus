/**
 * The page's side of the vault worker: one call per message, answered by
 * a promise.
 *
 * The worker is started on the first call and not before, so a person who
 * never opens a vault never loads the key code.
 */
import { VaultError, type VaultErrorCode } from './vaultErrors';
import type { VaultAnswer, VaultRequest, VaultResult } from './vaultSession';

/** What carries a request to a `VaultSession`. A worker in the app. */
export type VaultTransport = (request: VaultRequest) => Promise<VaultAnswer>;

/** The vault is not open in this tab. */
export class VaultLockedError extends Error {
	constructor() {
		super('vault locked');
		this.name = 'VaultLockedError';
	}
}

function workerTransport(): VaultTransport {
	let worker: Worker | null = null;
	let next = 1;
	const waiting = new Map<number, (answer: VaultAnswer) => void>();

	return (request) =>
		new Promise<VaultAnswer>((resolve, reject) => {
			if (!worker) {
				try {
					worker = new Worker(new URL('./vaultWorker.ts', import.meta.url), { type: 'module' });
				} catch {
					reject(new VaultError('browser_unsupported'));
					return;
				}
				worker.onmessage = (event: MessageEvent<{ id: number; answer: VaultAnswer }>) => {
					waiting.get(event.data.id)?.(event.data.answer);
					waiting.delete(event.data.id);
				};
				// The worker died (out of memory while stretching, most likely).
				// Whatever it held is gone, so every caller hears "failed" and
				// the next call starts a new one, locked.
				worker.onerror = () => {
					for (const answer of waiting.values()) answer({ ok: false, code: 'failed' });
					waiting.clear();
					worker?.terminate();
					worker = null;
				};
			}
			const id = next++;
			waiting.set(id, resolve);
			worker.postMessage({ id, request });
		});
}

let transport: VaultTransport | null = null;

/** Tests put a `VaultSession` here in place of the worker. */
export function setVaultTransport(t: VaultTransport | null): void {
	transport = t;
}

/**
 * Ask the worker.
 *
 * @throws VaultLockedError when the request needs an opened vault.
 * @throws VaultError with the worker's code otherwise (`wrong_secret`,
 *   `invalid_phrase`, `tampered`, …).
 */
export async function vaultCall<Op extends VaultRequest['op']>(
	request: Extract<VaultRequest, { op: Op }>
): Promise<Extract<VaultResult, { op: Op }>> {
	transport ??= workerTransport();
	const answer = await transport(request);
	if (answer.ok) return answer.result as Extract<VaultResult, { op: Op }>;
	if (answer.code === 'locked') throw new VaultLockedError();
	throw new VaultError(answer.code);
}

export type { VaultErrorCode };
