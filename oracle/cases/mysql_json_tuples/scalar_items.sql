select json_array((select max(price) from entries), (select tag from entries where id = 9), (select count(*) from entries) > 1) as doc
