select json_object('label', tag, 'pair', if(id < 2, json_array(id, price), json_object('tag', tag))) as doc from entries
