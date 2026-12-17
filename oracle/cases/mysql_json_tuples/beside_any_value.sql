select tag as k, json_array(count(*)) as t, json_object('price', any_value(price)) as doc from entries group by k
