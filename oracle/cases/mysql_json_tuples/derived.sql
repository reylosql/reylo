select json_array(d.id, d.price) as doc from (select id, price from entries where id < 3) d
