select json_object('expensive', price > 100, 'tagged', tag like 'e%') as doc from entries group by price > 100, tag like 'e%' with rollup
