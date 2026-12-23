select json_object('d', case when id % 2 = 1 then json_object('id', id) else json_array(name, email) end,
    'c', coalesce(case when email is not null then json_object('e', email) end, json_array(id)),
    'i', iif(id > 1, jsonb_object('b', big), jsonb_array(score)),
    'n', json_object('deep', case when id = 1 then json_array(1, 2) else json_object('k', name) end)) as doc,
  json_array(case when id > 1 then json_object('a', id) end, ifnull(case when id = 2 then json_array(id) end, json_object('z', score))) as arr
from users
