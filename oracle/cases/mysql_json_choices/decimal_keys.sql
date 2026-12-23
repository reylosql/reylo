select if(id > 1, json_object('tag', tag, 'cost', price), json_object('id', id, 'cost', price)) as doc from entries
