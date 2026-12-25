/**
 * Small wording helpers shared by the organization page's panels, so a
 * person and a storage amount read the same in every tab and dialog.
 */
import type { OrgUnitDto, OrgUnitUserDto } from '$lib/api/endpoints/orgUnits';
import { flattenUnits } from '$lib/api/endpoints/orgUnits';
import { formatBytes } from '$lib/utils/format';

/** The name to show for a person: display name, else username, else address. */
export function personLabel(u: {
	display_name?: string | null;
	username?: string | null;
	email: string;
}): string {
	return u.display_name?.trim() || u.username?.trim() || u.email;
}

/** "12.0 GB", or the given word when the amount is zero or unset (unlimited). */
export function storageLabel(bytes: number | null | undefined, unlimited: string): string {
	return bytes && bytes > 0 ? formatBytes(bytes) : unlimited;
}

/** How full a person's storage is, 0 to 100; 0 when unlimited. */
export function usagePercent(u: OrgUnitUserDto): number {
	if (u.storage_quota_bytes <= 0) return 0;
	return Math.min(100, Math.round((u.storage_used_bytes / u.storage_quota_bytes) * 100));
}

/** One `<option>` per unit, indented by depth, in tree order. */
export interface UnitOption {
	id: string;
	label: string;
}

export function unitOptions(units: OrgUnitDto[], skip?: (u: OrgUnitDto) => boolean): UnitOption[] {
	return flattenUnits(units)
		.filter((r) => !skip?.(r.unit))
		.map((r) => ({ id: r.unit.id, label: `${'\u2003'.repeat(r.depth)}${r.unit.name}` }));
}
