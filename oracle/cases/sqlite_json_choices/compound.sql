select json_object('u', id) as doc from users where id % 2 = 1
union all select json_array(name, score) from users where id % 2 = 0
union all values (json_array())
