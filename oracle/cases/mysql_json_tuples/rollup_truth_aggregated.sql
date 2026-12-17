select json_arrayagg(json_array(price > 100)) as doc from entries group by tag with rollup
