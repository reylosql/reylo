select json_array(max(price), count(*), min(tag)) as doc from entries where id > 9
