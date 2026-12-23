select json_object('d', case when id = 1 then json_object('a', id) else if(id = 2, json_array(tag), '[]') end) as doc from entries
