select array_remove(docs, null)::int[] as docs, array_remove(raws::jsonb[], null)::int[] as raws,
  array_remove(docs || docs, null)::numeric[] as doubled, array_remove(array(select unnest(docs)), null)::int[] as selected,
  array_remove(array[id, null], null)::numeric[] as numbers, array_remove(ids, null)::int8[] as ids,
  jsonb_build_object('docs', array_remove(docs, null)::int[], 'ids', array_remove(ids, null)::int8[]) as doc
from readings
