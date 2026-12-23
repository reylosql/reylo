select json_object('child', if(id < 2, json_object('x', id), '{}')) as doc from entries
