select if(id < 2, json_array(id, price), json_object('tag', tag)) as doc from entries
