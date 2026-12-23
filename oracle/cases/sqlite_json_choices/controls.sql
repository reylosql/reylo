select case when id % 2 = 1 then json_object('a', id) else 'none' end as text_beside,
  case when id % 2 = 1 then json_object('a', id) else doc end as column_beside,
  case when id % 2 = 1 then json_object('a', id) else json_extract(doc, '$') end as any_beside,
  json_object('t', case when id % 2 = 1 then json_object('a', id) else 'none' end) as text_inside,
  json_object('s', (select case when id > 1 then json_object('a', 1) else json_array(2) end)) as scalar_inside,
  json_object('l', lag(json_object('p', id), 1, json_array(0)) over (order by id)) as lag_inside,
  json_object('c', cast(case when id > 1 then json_object('a', 1) else json_array(2) end as text)) as cast_inside,
  json_object('v', (select item from shaped s where s.id = users.id)) as view_inside
from users
