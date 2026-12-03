//! The schema's fingerprint: one query whose answer changes when anything an analysis reads
//! changes, so that an analysis kept by it (`reylo/.cache/`, which the type check and the build
//! steps share) is current while the answer is. Every host runs this one text (`reylo-engine`'s
//! `sqlserver` program, through its `schema` request).
//!
//! It holds the server's version and, for every column, index and module (view, function,
//! procedure, trigger) of the database that the server did not ship itself, a line: a column with
//! its type, length, precision, scale, nullability, collation, identity and default; an index with
//! its key columns in order, whether each is included and whether the index is unique, filtered or
//! disabled; a module by a hash of its definition. The lines are hashed in their order, so that a
//! database built by the same migrations has the same fingerprint.

/// The query. Its one row is the server's version and a SHA-256 of every line.
pub const QUERY: &str = "select @@version + ' ' + convert(varchar(64), hashbytes('SHA2_256', string_agg(cast(x as nvarchar(max)), nchar(10)) within group (order by x)), 2) as fingerprint from (
    select concat_ws(' ', 'c', object_schema_name(c.object_id), object_name(c.object_id), c.column_id, c.name, type_name(c.user_type_id), c.max_length, c.precision, c.scale, c.is_nullable, c.collation_name, c.is_identity, c.is_computed, c.default_object_id) as x from sys.columns c join sys.objects o on o.object_id = c.object_id where o.is_ms_shipped = 0
    union all select concat_ws(' ', 'i', object_schema_name(i.object_id), object_name(i.object_id), i.name, i.is_unique, i.has_filter, i.is_disabled, ic.key_ordinal, ic.is_included_column, col_name(ic.object_id, ic.column_id)) from sys.indexes i join sys.index_columns ic on ic.object_id = i.object_id and ic.index_id = i.index_id join sys.objects o on o.object_id = i.object_id where o.is_ms_shipped = 0
    union all select concat_ws(' ', 'm', object_schema_name(m.object_id), object_name(m.object_id), convert(varchar(64), hashbytes('SHA2_256', m.definition), 2)) from sys.sql_modules m join sys.objects o on o.object_id = m.object_id where o.is_ms_shipped = 0
  ) t";
