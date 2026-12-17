select json_array(price > 100, tag = 'echo') as doc from entries group by price, price > 100, tag, tag = 'echo' with rollup
