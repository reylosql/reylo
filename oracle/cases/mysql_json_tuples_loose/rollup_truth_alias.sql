select price > 100 as expensive, json_array(price > 100) as doc from entries group by expensive with rollup
