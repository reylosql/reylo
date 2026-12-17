select json_array(tag, price) as doc from entries group by json_array(tag, price) with rollup
