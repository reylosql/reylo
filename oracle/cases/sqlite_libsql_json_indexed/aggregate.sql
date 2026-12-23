select json_group_array(json_object('a', id)) as lone,
  json_group_array(case when id > 1 then json_object('a', id) else json_array(name) end) as choice
from users indexed by users_a group by id % 2
