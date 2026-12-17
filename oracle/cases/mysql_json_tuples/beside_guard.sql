select tag as k, cast(coalesce(json_array(min(price)), max(tag)) as json) as t, json_object('price', any_value(price)) as doc from entries group by k
