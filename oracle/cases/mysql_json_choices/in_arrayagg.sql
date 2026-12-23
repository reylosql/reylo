select json_arrayagg(if(id = 2, json_object('id', id), json_array(id, code))) as doc from entries
