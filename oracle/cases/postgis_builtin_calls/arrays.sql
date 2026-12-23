select ARRAY[]::text[] as empty_text, coalesce(tags, ARRAY[]::text[]) as tags_or_empty,
  ARRAY[]::jsonb[] as empty_jsonb, ARRAY[]::int4[] as empty_int, ARRAY[]::varchar(3)[] as empty_varchar,
  '{}'::text[] as literal_text, '{a,NULL}'::text[] as literal_with_null,
  ARRAY['a', 'b']::text[] as listed, ARRAY['a', NULL]::text[] as listed_with_null,
  ARRAY[ARRAY['a'], ARRAY['b']]::text[] as nested, ARRAY[:tag]::text[] as tagged,
  ARRAY['a', name]::text[] as built
from jobs
