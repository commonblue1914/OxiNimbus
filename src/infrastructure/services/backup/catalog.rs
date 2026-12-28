//! What the database itself says it holds.
//!
//! The list of tables is read from the catalog on every run and never kept
//! in code: a table added by a later migration is in the next backup without
//! anyone remembering to add it, and a backup can never be silently short of
//! one. The same goes for foreign keys (the check after a load) and
//! sequences.

use sqlx::{PgConnection, Row};
use uuid::Uuid;

use super::{BackupError, Context, Result};

/// One ordinary table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    /// Columns a `COPY` can carry: generated columns are left out (the
    /// database computes them again on load).
    pub columns: Vec<String>,
    pub primary_key: Vec<String>,
    /// Has a `tenant_id` column.
    pub per_organization: bool,
}

impl Table {
    /// `schema.table`, the name used in manifests and file names.
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    /// `"schema"."table"`, for SQL.
    pub fn quoted(&self) -> String {
        format!("{}.{}", quote_ident(&self.schema), quote_ident(&self.name))
    }

    pub fn quoted_columns(&self) -> String {
        self.columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The column that names the organization a row belongs to, if any.
    /// `auth.tenants` is the list of organizations itself, keyed by `id`.
    pub fn organization_column(&self) -> Option<&'static str> {
        if self.per_organization {
            Some("tenant_id")
        } else if self.schema == "auth" && self.name == "tenants" {
            Some("id")
        } else {
            None
        }
    }

    /// `WHERE` clause restricting the table to one organization, or `None`
    /// for a server-wide table.
    pub fn organization_filter(&self, organization: Uuid) -> Option<String> {
        self.organization_column()
            .map(|c| format!("{} = '{}'::uuid", quote_ident(c), organization))
    }
}

/// Quote an identifier for SQL. Every name interpolated into a statement
/// here came from the catalog, and is quoted anyway.
pub fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// The migration bookkeeping table: rebuilt by the migrator, never copied.
const MIGRATIONS_TABLE: (&str, &str) = ("public", "_sqlx_migrations");

/// Every ordinary table outside the system schemas, with its columns.
pub async fn tables(conn: &mut PgConnection) -> Result<Vec<Table>> {
    let rows = sqlx::query(
        r#"
        SELECT n.nspname AS schema, c.relname AS name,
               ARRAY(SELECT a.attname::text FROM pg_attribute a
                      WHERE a.attrelid = c.oid AND a.attnum > 0
                        AND NOT a.attisdropped AND a.attgenerated = ''
                      ORDER BY a.attnum) AS columns,
               ARRAY(SELECT a.attname::text
                       FROM pg_index i
                       JOIN unnest(i.indkey) WITH ORDINALITY k(attnum, ord) ON true
                       JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum
                      WHERE i.indrelid = c.oid AND i.indisprimary
                      ORDER BY k.ord) AS primary_key,
               EXISTS (SELECT 1 FROM pg_attribute a
                        WHERE a.attrelid = c.oid AND a.attname = 'tenant_id'
                          AND NOT a.attisdropped) AS per_organization
          FROM pg_class c
          JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p')
           AND NOT c.relispartition
           AND c.relpersistence <> 't'
           AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND n.nspname NOT LIKE 'pg\_%'
         ORDER BY n.nspname, c.relname
        "#,
    )
    .fetch_all(&mut *conn)
    .await
    .context(|| "listing tables".to_string())?;

    Ok(rows
        .into_iter()
        .map(|r| Table {
            schema: r.get("schema"),
            name: r.get("name"),
            columns: r.get("columns"),
            primary_key: r.get("primary_key"),
            per_organization: r.get("per_organization"),
        })
        .filter(|t| (t.schema.as_str(), t.name.as_str()) != MIGRATIONS_TABLE)
        .collect())
}

/// One foreign key, as the pairs of columns it joins.
#[derive(Debug, Clone)]
pub struct ForeignKey {
    pub name: String,
    pub child: String,
    pub parent: String,
    pub child_columns: Vec<String>,
    pub parent_columns: Vec<String>,
    pub child_per_organization: bool,
}

pub async fn foreign_keys(conn: &mut PgConnection) -> Result<Vec<ForeignKey>> {
    let rows = sqlx::query(
        r#"
        SELECT con.conname::text AS name,
               format('%I.%I', cn.nspname, cc.relname) AS child,
               format('%I.%I', pn.nspname, pc.relname) AS parent,
               ARRAY(SELECT a.attname::text
                       FROM unnest(con.conkey) WITH ORDINALITY k(attnum, ord)
                       JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.attnum
                      ORDER BY k.ord) AS child_columns,
               ARRAY(SELECT a.attname::text
                       FROM unnest(con.confkey) WITH ORDINALITY k(attnum, ord)
                       JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.attnum
                      ORDER BY k.ord) AS parent_columns,
               EXISTS (SELECT 1 FROM pg_attribute a
                        WHERE a.attrelid = con.conrelid AND a.attname = 'tenant_id'
                          AND NOT a.attisdropped) AS child_per_organization
          FROM pg_constraint con
          JOIN pg_class cc ON cc.oid = con.conrelid
          JOIN pg_namespace cn ON cn.oid = cc.relnamespace
          JOIN pg_class pc ON pc.oid = con.confrelid
          JOIN pg_namespace pn ON pn.oid = pc.relnamespace
         WHERE con.contype = 'f'
           AND cn.nspname NOT IN ('pg_catalog', 'information_schema')
         ORDER BY 2, 1
        "#,
    )
    .fetch_all(&mut *conn)
    .await
    .context(|| "listing foreign keys".to_string())?;

    Ok(rows
        .into_iter()
        .map(|r| ForeignKey {
            name: r.get("name"),
            child: r.get("child"),
            parent: r.get("parent"),
            child_columns: r.get("child_columns"),
            parent_columns: r.get("parent_columns"),
            child_per_organization: r.get("child_per_organization"),
        })
        .collect())
}

/// A row that points at a parent that is not there.
#[derive(Debug, Clone)]
pub struct BrokenReference {
    pub constraint: String,
    pub child: String,
    pub parent: String,
    pub rows: i64,
}

/// Count, for every foreign key, the child rows whose parent is missing.
///
/// Rows are loaded with the database's own foreign-key checks switched off
/// (a table's parent may be loaded after it), so this is the check that
/// stands in for them: it runs inside the loading transaction, and any
/// finding rolls the load back.
///
/// With `organization`, only that organization's child rows are examined
/// (plus every server-wide child table), which is all a single-organization
/// restore wrote.
pub async fn broken_references(
    conn: &mut PgConnection,
    organization: Option<Uuid>,
) -> Result<Vec<BrokenReference>> {
    let mut broken = Vec::new();
    for fk in foreign_keys(conn).await? {
        let not_null = fk
            .child_columns
            .iter()
            .map(|c| format!("c.{} IS NOT NULL", quote_ident(c)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let join = fk
            .child_columns
            .iter()
            .zip(&fk.parent_columns)
            .map(|(c, p)| format!("p.{} = c.{}", quote_ident(p), quote_ident(c)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let scope = match organization {
            Some(id) if fk.child_per_organization => format!(" AND c.tenant_id = '{id}'::uuid"),
            _ => String::new(),
        };
        // `child` and `parent` are already quoted by format('%I.%I').
        let sql = format!(
            "SELECT count(*) FROM {child} c WHERE {not_null}{scope} \
             AND NOT EXISTS (SELECT 1 FROM {parent} p WHERE {join})",
            child = fk.child,
            parent = fk.parent,
        );
        let rows: i64 = sqlx::query_scalar(&sql)
            .fetch_one(&mut *conn)
            .await
            .context(|| format!("checking foreign key {} on {}", fk.name, fk.child))?;
        if rows > 0 {
            broken.push(BrokenReference {
                constraint: fk.name,
                child: fk.child,
                parent: fk.parent,
                rows,
            });
        }
    }
    Ok(broken)
}

/// A sequence that feeds a table column.
#[derive(Debug, Clone)]
pub struct OwnedSequence {
    /// `schema.sequence` (unquoted, as in manifests).
    pub name: String,
    /// Quoted, for SQL.
    pub quoted: String,
    pub table_quoted: String,
    pub column: String,
}

pub async fn owned_sequences(conn: &mut PgConnection) -> Result<Vec<OwnedSequence>> {
    let rows = sqlx::query(
        r#"
        SELECT format('%s.%s', sn.nspname, s.relname) AS name,
               format('%I.%I', sn.nspname, s.relname) AS quoted,
               format('%I.%I', tn.nspname, t.relname) AS table_quoted,
               a.attname::text AS column
          FROM pg_class s
          JOIN pg_namespace sn ON sn.oid = s.relnamespace
          JOIN pg_depend d ON d.objid = s.oid AND d.classid = 'pg_class'::regclass
                          AND d.refclassid = 'pg_class'::regclass AND d.deptype IN ('a', 'i')
          JOIN pg_class t ON t.oid = d.refobjid
          JOIN pg_namespace tn ON tn.oid = t.relnamespace
          JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = d.refobjsubid
         WHERE s.relkind = 'S'
           AND sn.nspname NOT IN ('pg_catalog', 'information_schema')
         ORDER BY 1
        "#,
    )
    .fetch_all(&mut *conn)
    .await
    .context(|| "listing sequences".to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| OwnedSequence {
            name: r.get("name"),
            quoted: r.get("quoted"),
            table_quoted: r.get("table_quoted"),
            column: r.get("column"),
        })
        .collect())
}

/// Raise a sequence to at least `floor` and at least the highest value its
/// column holds. Never lowers one: an id handed out once is not handed out
/// again, even when the rows that used it are gone.
pub async fn raise_sequence(
    conn: &mut PgConnection,
    seq: &OwnedSequence,
    floor: Option<i64>,
) -> Result<()> {
    let sql = format!(
        "SELECT setval('{seq}'::regclass, v, true) FROM ( \
           SELECT GREATEST( \
             (SELECT COALESCE(MAX({col}), 0) FROM {table}), \
             (SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM {seq}), \
             $1::bigint) AS v) x WHERE v > 0",
        seq = seq.quoted,
        col = quote_ident(&seq.column),
        table = seq.table_quoted,
    );
    sqlx::query(&sql)
        .bind(floor.unwrap_or(0))
        .execute(&mut *conn)
        .await
        .context(|| format!("raising sequence {}", seq.name))?;
    Ok(())
}

/// Refuse a connection that cannot see every organization's rows.
///
/// Tenant tables are under row-level security. A role the policies bind
/// sees only the default organization unless the session is in the
/// platform scope, so every backup connection enters it (`'*'`), and this
/// proves it took: a backup that quietly held one organization out of
/// several would read as complete.
pub async fn enter_platform_scope(conn: &mut PgConnection) -> Result<()> {
    sqlx::query("SELECT set_config('oxicloud.tenant_id', '*', false)")
        .execute(&mut *conn)
        .await
        .context(|| "entering the platform scope".to_string())?;
    let has_fn: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
          WHERE n.nspname = 'auth' AND p.proname = 'in_platform_scope')",
    )
    .fetch_one(&mut *conn)
    .await
    .context(|| "looking for auth.in_platform_scope".to_string())?;
    if !has_fn {
        // A database from before organizations existed: nothing is scoped.
        return Ok(());
    }
    let in_scope: bool = sqlx::query_scalar("SELECT auth.in_platform_scope()")
        .fetch_one(&mut *conn)
        .await
        .context(|| "checking the platform scope".to_string())?;
    if !in_scope {
        return Err(BackupError::new(
            "this connection could not enter the platform scope, so it would see only one \
             organization's rows; refusing to continue",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: &str, name: &str, per_organization: bool) -> Table {
        Table {
            schema: schema.into(),
            name: name.into(),
            columns: vec!["id".into(), "we\"ird".into()],
            primary_key: vec!["id".into()],
            per_organization,
        }
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(quote_ident("files"), "\"files\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(
            table("s", "t", false).quoted_columns(),
            "\"id\", \"we\"\"ird\""
        );
    }

    #[test]
    fn the_organization_filter_knows_the_three_kinds_of_table() {
        let org = Uuid::from_u128(7);
        // A tenant table is filtered on tenant_id.
        assert_eq!(
            table("storage", "files", true).organization_filter(org),
            Some(format!("\"tenant_id\" = '{org}'::uuid"))
        );
        // The list of organizations is filtered on its own id: without this
        // a single-organization snapshot would carry every organization's
        // name and state.
        assert_eq!(
            table("auth", "tenants", false).organization_filter(org),
            Some(format!("\"id\" = '{org}'::uuid"))
        );
        // A server-wide table has no organization.
        assert_eq!(
            table("auth", "admin_settings", false).organization_filter(org),
            None
        );
    }
}
