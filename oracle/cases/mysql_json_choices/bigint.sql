select if(id < 3, json_object('n', quantity), json_object('tag', tag)) as doc from entries
