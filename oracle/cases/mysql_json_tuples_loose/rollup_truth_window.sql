select json_arrayagg(json_array(price > 100)) over () as doc from entries group by price > 100 with rollup
