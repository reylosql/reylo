select if(id > 1, json_object('a', id, 'a', tag), json_array()) as doc from entries
