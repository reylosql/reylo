select case when id % 2 = 1 then json_object('id', id, 'email', email) else json_object('name', name) end as two,
  iif(score > 1, json_array(id, score), json_object('n', name)) as by_iif,
  if(score > 1, json_array(id), json_object('n', name)) as by_if,
  coalesce((select json_object('one', id) where id = 1), json_array(name)) as by_coalesce,
  ifnull((select json_object('one', id) where id = 1), json_array(name)) as by_ifnull,
  case when id = 1 then json_object('a', 1) when id = 2 then json_array(email) end as no_else,
  case when id > 2 then json_object('a', 1) when id > 1 then case when id = 2 then json_object('b', big) else json_array() end else json_group_array(1) end as nested,
  max(json_object('m', id), json_array(name)) as by_max,
  (select case when id > 1 then json_object('a', score) else json_array(2) end) as scalar
from users group by id
