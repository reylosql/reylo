select raws::jsonb[]::int[] as raws, array[raw]::jsonb[]::int[] as raw, array[raw]::jsonb[]::numeric[] as numbers,
  array[raw]::doc[]::int[] as domains, array[array[raw]]::jsonb[]::int[] as nested, docs::int[] as docs,
  coalesce(array[raw]::jsonb[], docs)::int[] as either, case when id > 1 then raws::jsonb[] else docs end::int[] as chosen
from readings
