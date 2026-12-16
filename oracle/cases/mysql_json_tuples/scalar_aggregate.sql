select (select json_array(count(*), max(price)) from entries where id > 9) as doc
