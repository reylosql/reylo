select json_array(cast(price > 100 as json), cast(active is null as json)) as doc from entries group by price > 100, active is null with rollup
