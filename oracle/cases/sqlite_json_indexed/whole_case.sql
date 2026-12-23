select json_object('d', case when id > 2 then json_object('p', id) else json_array(name) end) as whole
from users indexed by users_pick
