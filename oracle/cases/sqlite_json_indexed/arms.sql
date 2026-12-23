select json_object('d', case when id > 1 then json_object('a', id) else json_array(name) end) as choice,
  json_object('d', case when id > 1 then json_object('a', id) else json_object('a', 0) end) as same,
  json_object('d', json_object('a', id)) as lone,
  json_object('n', lower(name)) as plain,
  case when id > 1 then json_object('a', id) else json_array(name) end as top
from users indexed by users_a
