select ARRAY[ARRAY['a'], '{NULL}'] as literal, ARRAY[ARRAY['a'], '{NULL}']::text[] as literal_cast,
  ARRAY[ARRAY[1], '{NULL}']::int[] as numbers, ARRAY[ARRAY['a'], ARRAY['b']] as both,
  ARRAY[ARRAY['a'], (:pair)::text[]] as pair, ARRAY[ARRAY['a'], :other] as other,
  jsonb_build_object('literal', ARRAY[ARRAY['a'], '{NULL}'], 'both', ARRAY[ARRAY['a'], ARRAY['b']]) as doc,
  ARRAY[state, 'done']::state[] as states
from jobs
