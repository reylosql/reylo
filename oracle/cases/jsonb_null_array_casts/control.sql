select array[digits]::int[] as from_text, array[digits]::jsonb[]::text[] as back_to_text, array[digits]::jsonb[]::text[]::int[] as through_text,
  raws::varchar[] as same, docs::text[] as docs_text, unnest(array[digits]::int[]) as item, array[id, 2]::numeric[] as numbers,
  jsonb_build_object('n', array[digits]::int[]) as doc
from readings
