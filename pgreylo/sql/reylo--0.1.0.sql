\echo Use "CREATE EXTENSION reylo" to load this file. \quit

-- Every function analyses; none executes the statement it is given. Each runs with the caller's
-- rights and sees what the caller's own PREPARE and catalog reads would see, so every role may call
-- every one: a client's handshake, as any role, reads reylo.version().
GRANT USAGE ON SCHEMA @extschema@ TO PUBLIC;

CREATE FUNCTION @extschema@.version() RETURNS jsonb
AS 'MODULE_PATHNAME', 'reylo_version' LANGUAGE C STABLE STRICT;
COMMENT ON FUNCTION @extschema@.version() IS 'The version of the extension, and of the Reylo whose analysis it runs';

CREATE FUNCTION @extschema@.describe(query text) RETURNS jsonb
AS 'MODULE_PATHNAME', 'reylo_describe' LANGUAGE C STABLE STRICT;
COMMENT ON FUNCTION @extschema@.describe(text) IS 'What Parse/Describe reports for a statement: parameter types, and per result column its name, type and origin table column';

CREATE FUNCTION @extschema@.analyze(query text) RETURNS jsonb
AS 'MODULE_PATHNAME', 'reylo_analyze' LANGUAGE C STABLE STRICT;
COMMENT ON FUNCTION @extschema@.analyze(text) IS 'The Reylo analysis of a statement: parameter and column types, nullability, nested JSON shapes and the row count';

-- The catalog, in the same type model. These three are SQL over reylo.analyze: a relation's
-- columns are those of `SELECT * FROM it`, so a view's columns carry the NOT NULL of what the
-- view selects, which the catalog itself never records; a type is the type of `NULL::it`.

CREATE FUNCTION @extschema@.type(t regtype) RETURNS jsonb
LANGUAGE sql STABLE STRICT
AS $$
  SELECT CASE WHEN (SELECT typtype FROM pg_catalog.pg_type WHERE oid = t) = 'p'
    THEN pg_catalog.jsonb_build_object('kind', 'unknown')
    ELSE @extschema@.analyze(pg_catalog.format('SELECT NULL::%s AS v', pg_catalog.format_type(t, NULL))) -> 'columns' -> 0 -> 'type'
  END
$$;
COMMENT ON FUNCTION @extschema@.type(regtype) IS 'A type as a descriptor in Reylo''s type format: an integer, a decimal, text with an enum''s labels, an array of its element, a record of its fields, and unknown for a pseudo-type';

CREATE FUNCTION @extschema@.relation(rel regclass) RETURNS jsonb
LANGUAGE sql STABLE STRICT
AS $$
  SELECT pg_catalog.jsonb_build_object(
    'schema', n.nspname,
    'name', c.relname,
    'kind', CASE c.relkind WHEN 'r' THEN 'table' WHEN 'p' THEN 'table' WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized view' WHEN 'f' THEN 'foreign table' ELSE c.relkind::text END,
    'columns', (
      SELECT pg_catalog.jsonb_agg(col.value || pg_catalog.jsonb_build_object(
          'has_default', att.atthasdef OR att.attidentity <> '',
          'generated', att.attgenerated <> '',
          'identity', att.attidentity <> '') ORDER BY col.position)
      FROM pg_catalog.jsonb_array_elements(a.analysis -> 'columns') WITH ORDINALITY AS col(value, position)
      JOIN (SELECT x.*, pg_catalog.row_number() OVER (ORDER BY x.attnum) AS position
            FROM pg_catalog.pg_attribute x WHERE x.attrelid = rel AND x.attnum > 0 AND NOT x.attisdropped) att USING (position)),
    'keys', coalesce((
      SELECT pg_catalog.jsonb_agg(k.columns ORDER BY k.indisprimary DESC, k.indexrelid)
      FROM (SELECT i.indexrelid, i.indisprimary,
              (SELECT pg_catalog.jsonb_agg(att.attname ORDER BY key.position)
               FROM pg_catalog.unnest(i.indkey::int2[]) WITH ORDINALITY AS key(attnum, position)
               JOIN pg_catalog.pg_attribute att ON att.attrelid = i.indrelid AND att.attnum = key.attnum
               WHERE key.position <= i.indnkeyatts) AS columns
            FROM pg_catalog.pg_index i
            WHERE i.indrelid = rel AND i.indisunique AND i.indisvalid AND i.indpred IS NULL AND i.indexprs IS NULL) k), '[]'::jsonb))
  FROM pg_catalog.pg_class c
  JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace,
  LATERAL (SELECT @extschema@.analyze(pg_catalog.format('SELECT * FROM %s', rel)) AS analysis) a
  WHERE c.oid = rel
$$;
COMMENT ON FUNCTION @extschema@.relation(regclass) IS 'A table, view, materialized view or foreign table: each column''s type and nullability (a view''s from what it selects), whether an INSERT may omit it, and the unique keys';

CREATE FUNCTION @extschema@.function(fn regprocedure) RETURNS jsonb
LANGUAGE plpgsql STABLE STRICT
AS $$
DECLARE
  p pg_catalog.pg_proc;
  modes "char"[];
  types oid[];
  names text[];
  inputs text[] := '{}';
  args jsonb := '[]';
  result jsonb := NULL;
  columns jsonb := NULL;
  n_inputs int := 0;
  i int;
BEGIN
  SELECT * INTO p FROM pg_catalog.pg_proc WHERE oid = fn;
  -- An oidvector casts to an array that starts at 0; unnest it into one that starts at 1.
  types := coalesce(p.proallargtypes, ARRAY(SELECT pg_catalog.unnest(p.proargtypes::oid[])));
  names := coalesce(p.proargnames, '{}');
  modes := coalesce(p.proargmodes, pg_catalog.array_fill('i'::"char", ARRAY[coalesce(pg_catalog.array_length(types, 1), 0)]));
  FOR i IN 1 .. coalesce(pg_catalog.array_length(types, 1), 0) LOOP
    IF modes[i] IN ('i', 'b', 'v') THEN
      n_inputs := n_inputs + 1;
      inputs := inputs || pg_catalog.format('NULL::%s', pg_catalog.format_type(types[i], NULL));
      args := args || pg_catalog.jsonb_build_object(
        'name', nullif(names[i], ''),
        'mode', CASE modes[i] WHEN 'i' THEN 'in' WHEN 'b' THEN 'inout' ELSE 'variadic' END,
        'type', @extschema@.type(types[i]::regtype),
        'type_name', pg_catalog.format_type(types[i], NULL),
        'has_default', n_inputs > p.pronargs - p.pronargdefaults);
    END IF;
  END LOOP;
  -- A row type, OUT parameters or RETURNS TABLE: the rows are those of `SELECT * FROM fn(…)`.
  IF p.prokind = 'f' AND (p.proallargtypes IS NOT NULL AND modes && ARRAY['o', 'b', 't']::"char"[]
      OR (SELECT typtype FROM pg_catalog.pg_type WHERE oid = p.prorettype) = 'c') THEN
    columns := @extschema@.analyze(pg_catalog.format('SELECT * FROM %s(%s)', fn::regproc, pg_catalog.array_to_string(inputs, ', '))) -> 'columns';
  ELSIF p.prokind <> 'p' THEN
    result := pg_catalog.jsonb_build_object('type', @extschema@.type(p.prorettype::regtype), 'type_name', pg_catalog.format_type(p.prorettype, NULL));
  END IF;
  RETURN pg_catalog.jsonb_build_object(
    'schema', p.pronamespace::regnamespace::text,
    'name', p.proname,
    'kind', CASE p.prokind WHEN 'f' THEN 'function' WHEN 'p' THEN 'procedure' WHEN 'a' THEN 'aggregate' ELSE 'window' END,
    'language', (SELECT lanname FROM pg_catalog.pg_language WHERE oid = p.prolang),
    'strict', p.proisstrict,
    'volatility', CASE p.provolatile WHEN 'i' THEN 'immutable' WHEN 's' THEN 'stable' ELSE 'volatile' END,
    'returns_set', p.proretset,
    'args', args,
    'returns', result,
    'columns', columns);
END
$$;
COMMENT ON FUNCTION @extschema@.function(regprocedure) IS 'A function''s signature in Reylo''s type model: its arguments, and the type it returns or, for a row type, OUT parameters or RETURNS TABLE, its columns';
