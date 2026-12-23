select json_object('w', doc) as wrapped, json_object('r', json(doc)) as restored
from (select case when id % 2 = 1 then json_object('a', id) else json_array(name) end as doc from users)
