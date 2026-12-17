select json_object('last', coalesce((select json_array(f.id, f.tag) from entries f where f.id < e.id order by f.id desc limit 1), '[]')) as doc from entries e
