select user_id, max(case when length(title) > 3 then json_object('t', title) else json_array(id, body) end) as top,
  json_group_array(iif(body is null, json_object('id', id), json_array(title, body))) as items,
  json_group_array(case when id % 2 = 1 then json_object('odd', id) else json_array(id) end) filter (where body is not null) as filtered,
  json_group_object(title, case when body is null then json_array() else json_object('b', body) end) as by_title
from posts group by user_id
