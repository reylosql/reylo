select cast(if(id > 1, json_object('a', id), json_array()) as json) as doc from entries
