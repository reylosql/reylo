select array[y]::text[] as items, array_agg(y)::text[] as collected, array[array[y], array[y]]::text[] as rows_of_items,
  jsonb_build_object('items', array[y]::text[]) as doc
from lists group by id, y
