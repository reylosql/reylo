select r.id, unnest(r.raws::jsonb[]::int[]) as item, 7 = any (r.raws::jsonb[]::int[]) as found,
  7 <> all (array[r.raw]::jsonb[]::int[]) as missing, (r.raws::jsonb[]::int[])[1] as first,
  jsonb_build_object('raws', r.raws::jsonb[]::int[], 'raw', array[r.raw]::jsonb[]::int[]) as doc
from readings r
