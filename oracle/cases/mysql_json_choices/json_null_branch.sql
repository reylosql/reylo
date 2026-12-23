select if(id > 1, json_object('a', id), cast('null' as json)) as doc from entries
