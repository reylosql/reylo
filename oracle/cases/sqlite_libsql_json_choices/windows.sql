select lag(json_object('prev', id), 1, json_array('first')) over (order by id) as lagged,
  lead(json_array(id), 1, json_object('last', name)) over (order by id) as led,
  first_value(case when id % 2 = 1 then json_object('a', id) else json_array(name) end) over (order by id) as first
from users
