//! The schema's fingerprint: one query whose answer changes when anything an analysis reads
//! changes, so that an analysis kept by it (`reylo/.cache/`, which the type check and the build
//! steps share) is current while the answer is. Every host runs this one text (`reylo-engine`'s
//! `sqlserver` program, through its `schema` request).
//!
//! It holds the server's version, the database's compatibility level and collation, the session's
//! default schema and whether a name's case is ignored, which decide what a statement may call, how
//! its text compares and where an unqualified name goes; and, for every column, index, module (view, function,
//! procedure, trigger), synonym and sequence of the database that the server did not ship itself,
//! a line: a column with its type, length, precision, scale, nullability, collation, identity,
//! whether it is hidden and its default; an index with its key columns in order in its one line,
//! whether each is included, and whether the index is unique, a primary key, filtered (and by what,
//! which a login may not be let read), disabled or hypothetical, and whether it ignores duplicate keys; a module by a hash of its definition; a synonym by what it
//! names; a sequence by its type; each reference a view, a function, a computed column, a
//! constraint or a security policy makes, and whether the database it names exists,
//! by what it names and what that resolves to; a trigger by its table (none for the database's DDL
//! triggers) and whether it is enabled; a foreign key by its column pairs, trust and actions, and a graph
//! edge constraint by its edge table, its two node tables and its action; a system-versioned table by its history table;
//! and a security policy's predicate by its table, its operation and its text. A name the server made up (an unnamed key's) is left out, and the
//! lines are hashed in their order, so that a database built by the same migrations has the same
//! fingerprint. The catalog's columns are of several collations, each text read in the database's own.

/// The query. Its one row is the server's version, the database's settings and a SHA-256 of every line.
pub const QUERY: &str = "select concat(@@version, ' ', (select compatibility_level from sys.databases where name = db_name()), ' ', convert(nvarchar(128), databasepropertyex(db_name(), 'Collation')) collate database_default, ' ', schema_name() collate database_default, ' ', case when N'id' = N'ID' collate catalog_default then 1 else 0 end, ' ', convert(varchar(64), hashbytes('SHA2_256', string_agg(cast(x as nvarchar(max)), nchar(10)) within group (order by x)), 2)) as fingerprint from (
    select concat_ws(' ', 'c', quotename(object_schema_name(c.object_id)) collate database_default, quotename(object_name(c.object_id)) collate database_default, c.column_id, quotename(c.name) collate database_default, type_name(c.user_type_id) collate database_default, c.max_length, c.precision, c.scale, c.is_nullable, c.collation_name collate database_default, c.is_identity, c.is_masked, c.is_computed, c.is_hidden, d.definition collate database_default) as x from sys.columns c join sys.objects o on o.object_id = c.object_id left join sys.default_constraints d on d.object_id = c.default_object_id where o.is_ms_shipped = 0
    union all select concat_ws(' ', 'i', quotename(object_schema_name(i.object_id)) collate database_default, quotename(object_name(i.object_id)) collate database_default, case when k.is_system_named = 1 then '' else quotename(i.name) collate database_default end, i.is_unique, i.is_primary_key, i.has_filter, i.is_hypothetical, i.filter_definition collate database_default, i.is_disabled, i.ignore_dup_key, (select string_agg(cast(concat_ws(':', quotename(col_name(ic.object_id, ic.column_id)) collate database_default, ic.key_ordinal, ic.is_included_column) as nvarchar(max)), ',') within group (order by ic.key_ordinal, ic.index_column_id) from sys.index_columns ic where ic.object_id = i.object_id and ic.index_id = i.index_id)) from sys.indexes i join sys.objects o on o.object_id = i.object_id left join sys.key_constraints k on k.parent_object_id = i.object_id and k.unique_index_id = i.index_id where o.is_ms_shipped = 0 and i.type > 0
    union all select concat_ws(' ', 'm', object_schema_name(m.object_id) collate database_default, object_name(m.object_id) collate database_default, convert(varchar(64), hashbytes('SHA2_256', m.definition), 2)) from sys.sql_modules m join sys.objects o on o.object_id = m.object_id where o.is_ms_shipped = 0
    union all select concat_ws(' ', 's', schema_name(s.schema_id) collate database_default, s.name collate database_default, s.base_object_name collate database_default) from sys.synonyms s
    union all select concat_ws(' ', 'q', schema_name(q.schema_id) collate database_default, q.name collate database_default, type_name(q.user_type_id) collate database_default) from sys.sequences q
    union all select concat_ws(' ', 'd', object_schema_name(coalesce(nullif(o.parent_object_id, 0), d.referencing_id)) collate database_default, object_name(coalesce(nullif(o.parent_object_id, 0), d.referencing_id)) collate database_default, o.type collate database_default, d.referencing_minor_id, d.referenced_server_name collate database_default, d.referenced_database_name collate database_default, d.referenced_schema_name collate database_default, d.referenced_entity_name collate database_default, object_schema_name(d.referenced_id) collate database_default, object_name(d.referenced_id) collate database_default, case when d.referenced_database_name is not null and db_id(d.referenced_database_name) is null then 'none' end) from sys.sql_expression_dependencies d join sys.objects o on o.object_id = d.referencing_id where o.is_ms_shipped = 0 and d.referencing_class = 1 and o.type in ('V', 'FN', 'IF', 'TF', 'D', 'C', 'U', 'SP')
    union all select concat_ws(' ', 'k', object_schema_name(k.parent_object_id) collate database_default, object_name(k.parent_object_id) collate database_default, case when k.is_system_named = 1 then '' else k.name collate database_default end, convert(varchar(64), hashbytes('SHA2_256', k.definition), 2), k.is_disabled, k.is_not_trusted, k.is_not_for_replication) from sys.check_constraints k join sys.objects o on o.object_id = k.parent_object_id where o.is_ms_shipped = 0
    union all select concat_ws(' ', 't', t.parent_class, object_schema_name(t.parent_id) collate database_default, object_name(t.parent_id) collate database_default, t.name collate database_default, t.is_disabled, t.is_instead_of_trigger) from sys.triggers t
    union all select concat_ws(' ', 'g', object_schema_name(e.parent_object_id) collate database_default, object_name(e.parent_object_id) collate database_default, object_schema_name(c.from_object_id) collate database_default, object_name(c.from_object_id) collate database_default, object_schema_name(c.to_object_id) collate database_default, object_name(c.to_object_id) collate database_default, e.delete_referential_action, e.is_disabled) from sys.edge_constraints e join sys.edge_constraint_clauses c on c.object_id = e.object_id
    union all select concat_ws(' ', 'f', quotename(object_schema_name(f.parent_object_id)) collate database_default, quotename(object_name(f.parent_object_id)) collate database_default, quotename(object_schema_name(f.referenced_object_id)) collate database_default, quotename(object_name(f.referenced_object_id)) collate database_default, f.delete_referential_action, f.update_referential_action, f.is_disabled, f.is_not_trusted, f.is_not_for_replication, i.is_primary_key, (select string_agg(cast(concat_ws(':', k.parent_column_id, k.referenced_column_id) as nvarchar(max)), ',') within group (order by k.constraint_column_id) from sys.foreign_key_columns k where k.constraint_object_id = f.object_id)) from sys.foreign_keys f left join sys.indexes i on i.object_id = f.referenced_object_id and i.index_id = f.key_index_id
    union all select concat_ws(' ', 'h', schema_name(t.schema_id) collate database_default, t.name collate database_default, t.temporal_type, object_schema_name(t.history_table_id) collate database_default, object_name(t.history_table_id) collate database_default) from sys.tables t where t.history_table_id is not null
    union all select concat_ws(' ', 'p', object_schema_name(p.object_id) collate database_default, object_name(p.object_id) collate database_default, object_schema_name(p.target_object_id) collate database_default, object_name(p.target_object_id) collate database_default, p.predicate_type, p.operation, p.predicate_definition collate database_default, s.is_enabled) from sys.security_predicates p join sys.security_policies s on s.object_id = p.object_id
  ) t";

#[cfg(test)]
mod tests {
    /// Every catalog view and database property the engine reads is one the fingerprint reads, so
    /// that a change to it moves the fingerprint.
    #[test]
    fn the_fingerprint_reads_what_the_engine_reads() {
        assert!(super::QUERY.contains(crate::cardinality::IGNORES_CASE));
        // Every column of an index, too: a login that may not read a filter still sees there is one.
        for query in [crate::cardinality::unique_keys(1).as_str(), crate::cardinality::IGNORES_DUPLICATES, crate::ids::KEYS] {
            for column in query.split(|c: char| !(c.is_ascii_lowercase() || c == '_' || c == '.')).filter(|word| word.starts_with("i.") || word.starts_with("ic.")) {
                assert!(super::QUERY.contains(column), "the engine reads {column}, which the fingerprint doesn't");
            }
        }
        // The describe procedures read the catalog the lines above cover.
        let described = ["sys.dm_exec_describe_first_result_set", "sys.sp_describe_undeclared_parameters"];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&root).unwrap().flatten() {
            if entry.file_name() == "schema_fingerprint.rs" {
                continue;
            }
            let source = std::fs::read_to_string(entry.path()).unwrap();
            for (i, _) in source.match_indices("sys.") {
                let name: String = format!("sys.{}", source[i + 4..].chars().take_while(|c| c.is_ascii_lowercase() || *c == '_').collect::<String>());
                if !described.contains(&name.as_str()) {
                    assert!(super::QUERY.contains(&name), "{}: the engine reads {name}, which the fingerprint doesn't", entry.file_name().to_string_lossy());
                }
            }
            for (i, _) in source.match_indices("databasepropertyex(db_name(), '") {
                let property: String = source[i + "databasepropertyex(db_name(), '".len()..].chars().take_while(|c| *c != '\'').collect();
                assert!(super::QUERY.contains(&format!("databasepropertyex(db_name(), '{property}')")), "the engine reads the database's {property}, which the fingerprint doesn't");
            }
        }
    }
}
