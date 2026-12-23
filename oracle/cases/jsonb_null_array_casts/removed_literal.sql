select array_remove('{"null",1}', null::jsonb)::int[] as typed, array_remove('{"null",1}', null::doc)::int[] as domain,
  array_remove('{"null",1}'::jsonb[], null)::int[] as cast_first, array_remove('{1,2}', null::int)::int8[] as numbers,
  jsonb_build_object('typed', array_remove('{"null",1}', null::jsonb)::int[]) as doc
from readings
