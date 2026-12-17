select json_array(row_number() over w, tag) as t, json_object('price', price, 'quantity', quantity) as doc from entries window w as (order by id)
