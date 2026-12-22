select jsonb_build_object('hash', hashtext(name), 'size', abs(length(name)), 'none', ARRAY[]::text[],
  'tags', coalesce(tags, ARRAY[]::text[]), 'listed', ARRAY['a', name]::text[], 'maybe', ARRAY[name, note]::text[],
  'wrapped', ARRAY[tags]::text[], 'literal', '{a,NULL}'::text[]) as doc
from jobs
