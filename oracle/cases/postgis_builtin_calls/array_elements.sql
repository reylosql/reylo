select ARRAY[tags]::text[] as wrapped, ARRAY[tags, tags]::text[] as wrapped_twice, ARRAY[NULL]::text[] as null_element,
  ARRAY[ARRAY[NULL], ARRAY['a']]::text[] as nested_null, ARRAY[ARRAY['a'], '{NULL}']::text[] as nested_literal,
  ARRAY[1, 2]::text[] as numbers, ARRAY[size, length(name)]::text[] as counted, ARRAY[name, note]::text[] as maybe,
  ARRAY[(:pair)::text[]]::text[] as pair, ARRAY[shape]::text[] as drawn, ARRAY[shapes]::text[] as all_drawn,
  shapes::text[] as cast_whole, tags::text[] as same
from jobs
