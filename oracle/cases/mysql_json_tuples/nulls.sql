select json_array(null, nullif(id, id), nullif(id, 2), price, val, cast('null' as json)) as doc from entries
