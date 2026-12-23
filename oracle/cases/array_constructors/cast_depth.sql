select ARRAY[ARRAY['a'], ARRAY[name]]::text[] as texts, ARRAY[ARRAY[1], ARRAY[size]]::numeric[] as numbers,
  ARRAY[ARRAY[ARRAY[1]]]::int8[] as deep, ARRAY[size, 2]::int8[] as flat, array_agg(array[size])::int8[] as grouped,
  array(select array[1, 2])::numeric[] as selected, array_agg(tags)::varchar[] is null as skipped,
  jsonb_build_object('texts', ARRAY[ARRAY['a'], ARRAY[name]]::text[], 'numbers', ARRAY[ARRAY[1]]::numeric[]) as doc
from jobs where tags is not null group by id
