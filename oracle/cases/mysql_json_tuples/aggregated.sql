select json_arrayagg(json_array(tag, price)) as doc from entries
