select ARRAY[array_agg(name), '{NULL}'] as collected, ARRAY[array(select 'a'::text), '{NULL}'] as selected,
  ARRAY['{NULL,open}', enum_range(null::state)] as labels, ARRAY[array_agg(name), '{NULL}']::text[] as cast_whole,
  ARRAY[array_agg(size), array_agg(size)] as sizes, jsonb_build_object('a', ARRAY[array(select 'a'::text), '{NULL}']) as doc
from jobs group by id
