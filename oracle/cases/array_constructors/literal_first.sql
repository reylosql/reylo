select ARRAY['{NULL}', ARRAY['a']] as literal, ARRAY['{NULL}', ARRAY['a']]::text[] as literal_cast,
  ARRAY['{NULL}', array(select 'a'::text)] as selected, ARRAY[:other, ARRAY['a']] as other,
  jsonb_build_object('literal', ARRAY['{NULL}', ARRAY['a']]) as doc
from jobs
