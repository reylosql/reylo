select json_arrayagg(json_array(id = 1, active, true)) as doc from entries
