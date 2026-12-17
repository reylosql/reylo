select (select json_array(id, price) from entries where id = 4) as doc
