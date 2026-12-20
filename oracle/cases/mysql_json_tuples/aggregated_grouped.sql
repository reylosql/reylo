select tag, json_arrayagg(json_array(id, price)) as doc from entries group by tag
