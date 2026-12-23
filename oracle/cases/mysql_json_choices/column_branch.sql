select if(id > 1, json_object('a', id), val) as doc, json_object('k', if(id > 1, json_object('a', id), val)) as inside from entries
