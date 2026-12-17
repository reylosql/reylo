select json_array(count(*)) as t, json_object('price', price) as doc from entries group by price with rollup
