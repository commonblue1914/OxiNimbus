/**
 * Secure view (view-only sharing with watermarked pages).
 *
 * A secure viewer may look at a file but never fetch its bytes: the server
 * draws each page as a PNG with the viewer's name, email and the time across
 * it, and no other door answers them. These wrappers are the web app's whole
 * reach into that surface — no download URL is built here on purpose.
 * Design: `docs/architecture/secure-view.md`.
 */
import { apiErrorFromResponse, apiFetch, apiJson } from '$lib/api/client';
import { getCsrfHeaders } from '$lib/api/csrf';
import { withBase } from '$lib/utils/appPath';
import type {
	SecureViewFileDto,
	SecureViewFolderDto,
	SecureViewSettingsDto,
	SecureViewStatusDto
} from '$lib/api/generated/openapi/types.gen';

export type { SecureViewFileDto, SecureViewFolderDto, SecureViewSettingsDto };

/**
 * Whether the caller's organization has secure view on. Any signed-in member
 * may ask; the share dialog offers the role by it.
 */
export async function fetchSecureViewStatus(): Promise<boolean> {
	const body = await apiJson<SecureViewStatusDto>('/api/secure-view/status', {
		credentials: 'same-origin'
	});
	return body.enabled === true;
}

/** A file's name, kind and page count, as a secure viewer may see them. */
export function describeSecureFile(id: string): Promise<SecureViewFileDto> {
	return apiJson<SecureViewFileDto>(`/api/secure-view/files/${encodeURIComponent(id)}`, {
		credentials: 'same-origin'
	});
}

/** A folder's sub-folders and files, as a secure viewer may see them. */
export function listSecureFolder(id: string): Promise<SecureViewFolderDto> {
	return apiJson<SecureViewFolderDto>(`/api/secure-view/folders/${encodeURIComponent(id)}`, {
		credentials: 'same-origin'
	});
}

/**
 * Address of one drawn page (from 1). An `<img>` loads it with the session
 * cookie; the server answers `Cache-Control: private, no-store`, so the
 * watermarked picture is not kept by the browser.
 */
export function securePageUrl(id: string, page: number): string {
	return withBase(`/api/secure-view/files/${encodeURIComponent(id)}/pages/${page}`);
}

/** The organization's switch, with who changed it last (administrators). */
export function fetchSecureViewSettings(): Promise<SecureViewSettingsDto> {
	return apiJson<SecureViewSettingsDto>('/api/admin/tenant/secure-view', {
		credentials: 'same-origin'
	});
}

/** Turn secure view on or off for the organization (administrators). */
export async function setSecureViewEnabled(enabled: boolean): Promise<SecureViewSettingsDto> {
	const res = await apiFetch('/api/admin/tenant/secure-view', {
		method: 'PUT',
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json', ...getCsrfHeaders() },
		body: JSON.stringify({ enabled })
	});
	if (!res.ok) throw await apiErrorFromResponse(res);
	return (await res.json()) as SecureViewSettingsDto;
}
