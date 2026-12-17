select coalesce(json_array(id, price), '[]') as doc, ifnull(json_object('id', id), '{}') as obj from entries
