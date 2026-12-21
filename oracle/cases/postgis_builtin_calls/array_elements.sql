select ARRAY[tags]::text[] as wrapped, ARRAY[NULL]::text[] as null_element,
  ARRAY[ARRAY[NULL], ARRAY['a']]::text[] as nested_null, ARRAY[1, 2]::text[] as numbers,
  ARRAY[true]::text[] as flags, ARRAY[(:pair)::text[]]::text[] as pair
from jobs
