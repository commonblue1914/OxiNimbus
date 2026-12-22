//! Port for a tenant's switch of an optional add-on: OCR (whether its
//! files may be sent to the server's Apache Tika) or virus scanning
//! (whether its uploads must pass the server's scanner).
//!
//! Each switch is the tenant's own setting, stored in its own
//! tenant-scoped table (row-level security): `storage.tenant_ocr_settings`,
//! `storage.tenant_antivirus_settings`. Every method acts on the tenant
//! the CALLING TASK runs for. Who may change a switch is decided by
//! `TenantSwitchService`, never by an implementation of this port.
//!
//! Design: `docs/architecture/content-extraction.md` (OCR),
//! `docs/architecture/virus-scanning.md` (scanning).

use async_trait::async_trait;
use uuid::Uuid;

use crate::common::errors::DomainError;

/// The switch of a tenant that never set one, for every add-on.
///
/// THE default, in one place. A single-tenant install follows the server
/// setting alone, as OpenCloud does for its Tika extractor and its
/// antivirus service: configured on the server = on. In multi-tenant mode
/// an add-on acts on a tenant's files only once one of its administrators
/// turns it on (off by default: sending a tenant's files to another
/// service, or refusing its uploads on that service's word, is the
/// tenant's decision, not the platform's).
pub fn switch_default_for_mode(multi_tenant: bool) -> bool {
    !multi_tenant
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait TenantSwitchPort: Send + Sync + 'static {
    /// The current tenant's stored switch; `None` if it never set one.
    async fn get(&self) -> Result<Option<bool>, DomainError>;

    /// Store the current tenant's switch. What else a change does is the
    /// add-on's (turning OCR off marks the tenant's files as due for OCR
    /// again, should it be turned back on).
    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new tenant on a multi-tenant server has every add-on off until
    /// its administrator turns it on; a single-tenant install follows the
    /// server setting.
    #[test]
    fn an_add_on_is_off_for_a_new_tenant_and_on_for_a_single_tenant_install() {
        assert!(!switch_default_for_mode(true));
        assert!(switch_default_for_mode(false));
    }
}
