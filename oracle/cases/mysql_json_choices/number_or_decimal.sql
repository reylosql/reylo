select if(id = 1, json_object('cost', price), json_object('cost', id)) as doc from entries
