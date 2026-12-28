/// <reference lib="webworker" />
/**
 * The vault worker: the one place in the browser where an opened vault
 * key set exists.
 *
 * A worker for two reasons. Stretching a passphrase takes 64 MiB and about
 * a second, which would freeze the page; and the opened keys stay out of
 * the page's own memory, where every script of the app can reach. It is
 * NOT a defence against a server that sends a changed web app: such an
 * app can ask this worker for anything. See
 * `docs/architecture/vault-keys.md` § What this does not protect against.
 *
 * One worker per tab. A reload or a closed tab is a locked vault.
 */
import { VaultSession, type VaultRequest } from './vaultSession';

const session = new VaultSession();

self.onmessage = (event: MessageEvent<{ id: number; request: VaultRequest }>) => {
	const { id, request } = event.data;
	void session.handle(request).then((answer) => self.postMessage({ id, answer }));
};
