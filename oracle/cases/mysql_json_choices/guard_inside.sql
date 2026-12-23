select json_object('d', if(id > 1, coalesce(json_object('a', id), tag), json_object('b', 1))) as doc from entries
