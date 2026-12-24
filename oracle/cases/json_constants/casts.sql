select jsonb_build_object('text', 'x'::text, 'varchar', 'x'::varchar, 'int8', '7'::int8, 'float8', 1.5::float8, 'bool', true::bool) as kept,
  jsonb_build_object('char', 'xyz'::"char", 'name', 'x'::name, 'bpchar', 'x'::char(3), 'cut', 'xyz'::varchar(2), 'real', 0.1::real, 'numeric', 7::numeric, 'slash', 'a\b', 'line', E'a\nb') as others
