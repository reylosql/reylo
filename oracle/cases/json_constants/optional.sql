-- Two kinds of document that share a key only one of them may leave out stay two.
select case when id = 1 then json_object('kind': 'gift', 'note': note absent on null returning jsonb) else jsonb_build_object('kind', 'plain', 'note', kind) end as doc,
  jsonb_strip_nulls(jsonb_build_object('kind', 'card', 'n', 1, 'note', note)) as stripped
from payment
